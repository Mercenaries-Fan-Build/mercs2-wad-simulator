//! Job `ap_anim_graph`: exe functions of the animation graph's node classes checked against their own bytes. Each
//! `fn_vectors/<va>.yaml` is run by `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read
//! here, the port's own item is called with the same inputs, and every captured output is compared bit for bit.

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
        b.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()
    }

    /// The text of a NUL-terminated byte buffer (the whole buffer when it holds no NUL).
    pub fn c_string(b: &[u8]) -> String {
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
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
}

use mercs2_anim::graph::{Blend, Sampler, SamplerClip, Track};
use support::{all_returned, c_string, calls, floats, load, word};

const FN_738630: &str = include_str!("fn_vectors/00738630.vec");
const FN_738630_NULL: &str = include_str!("fn_vectors/00738630_null.vec");
const FN_738660: &str = include_str!("fn_vectors/00738660.vec");
const FN_738660_ROUND: &str = include_str!("fn_vectors/00738660_round.vec");
const FN_7457D0: &str = include_str!("fn_vectors/007457d0.vec");
const FN_745570: &str = include_str!("fn_vectors/00745570.vec");
const FN_738320: &str = include_str!("fn_vectors/00738320.vec");
const FN_738320_NOMASK: &str = include_str!("fn_vectors/00738320_nomask.vec");

/// The bump allocator's first block (`0x84AC20` in the harness).
const BUMP_BLOCK: u32 = 0x0C00_0000;

/// One row of `0x738320`: the track's mask pointer and count word and the skeleton's bone count come from the row's inputs,
/// the port's `Track::set_bone_weight` runs on the same state, and the exe's resulting mask, count word, mask pointer and
/// calls to the free stub (`0x84ACD0`) are compared with it. `old_mask` is the mask words the exe's track held (`None`: no
/// mask); `exe_mask` is the mask words the exe's track holds afterwards.
struct Row<'a> {
    case: usize,
    track_in: &'a [u8],
    track_out: &'a [u8],
    bones: u32,
    index: u32,
    weight: u32,
    old_mask: Option<Vec<u32>>,
    exe_mask: &'a [u32],
    exe_calls: &'a [(u32, Vec<u32>)],
}

fn compare_row(row: Row) {
    let Row { case, track_in, track_out, bones, index, weight, old_mask, exe_mask, exe_calls } = row;
    let count_in = u16::from_le_bytes([track_in[28], track_in[29]]);
    let ptr_in = word(track_in, 24);
    let short = ptr_in == 0 || bones > u32::from(count_in);
    let mut track = Track::free();
    track.mask = old_mask.map(|m| m.iter().map(|&b| f32::from_bits(b)).collect());
    track.set_bone_weight(bones as usize, index, f32::from_bits(weight)).expect("the index is inside the mask");
    let mask = track.mask.as_ref().expect("the mask exists afterwards");
    // The count word and the mask pointer: replaced by the allocation when the fill ran, kept otherwise.
    let count_out = u16::from_le_bytes([track_out[28], track_out[29]]);
    if short {
        assert_eq!(u32::from(count_out), bones & 0xFFFF, "case {case}: the count word after the fill");
        assert_eq!(word(track_out, 24), BUMP_BLOCK, "case {case}: the mask is the allocator's block");
    } else {
        assert_eq!(&track_out[24..30], &track_in[24..30], "case {case}: count word and mask pointer kept");
    }
    assert_eq!(mask.len(), exe_mask.len(), "case {case}: mask length");
    for (i, f) in mask.iter().enumerate() {
        assert_eq!(f.to_bits(), exe_mask[i], "case {case}: mask word {i}");
    }
    // The free stub: called once with the old mask pointer when a mask was held and too small, never otherwise.
    let freed = ptr_in != 0 && bones > u32::from(count_in);
    assert_eq!(exe_calls.len(), usize::from(freed), "case {case}: calls to the free stub");
    if freed {
        assert_eq!(exe_calls[0].1[0], ptr_in, "case {case}: the freed pointer is the old mask");
    }
}

/// `0x738320` (`Track::set_bone_weight`) with a mask in place: mask kept when it holds at least the skeleton's bone count,
/// else freed and reallocated and filled with 1.0 first. The row's `maskbuf` input is the mask the port's track starts with
/// (the first `count word` words of it; the exe's words past the count are the buffer's and are checked untouched).
#[test]
fn fn_00738320_set_bone_weight() {
    let v = load(FN_738320, "0x00738320");
    assert_eq!(v.cases.len(), 6, "the spec's six cases");
    all_returned(&v.cases);
    let (mut kept, mut reallocated) = (0, 0);
    for c in &v.cases {
        // Inputs: track (32), blk (16), index, weight, skel (32: bone count at +0x10), maskbuf (64). Outputs: track, maskbuf, mem (64), calls.
        let count_in = usize::from(u16::from_le_bytes([c.inputs[0][28], c.inputs[0][29]]));
        let bones = word(&c.inputs[4], 16);
        let index = word(&c.inputs[2], 0);
        let weight = word(&c.inputs[3], 0);
        let in_mask = floats(&c.inputs[5]);
        let short = bones as usize > count_in;
        let exe_mask = if short { floats(&c.outputs[2])[..bones as usize].to_vec() } else { floats(&c.outputs[1])[..count_in].to_vec() };
        if !short {
            assert_eq!(&c.outputs[1][count_in * 4..], &c.inputs[5][count_in * 4..], "case {}: words past the count untouched", c.index);
        }
        compare_row(Row {
            case: c.index as usize,
            track_in: &c.inputs[0],
            track_out: &c.outputs[0],
            bones,
            index,
            weight,
            old_mask: Some(in_mask[..count_in].to_vec()),
            exe_mask: &exe_mask,
            exe_calls: &calls(&c.outputs[3], 1),
        });
        if short {
            reallocated += 1;
        } else {
            kept += 1;
        }
    }
    assert_eq!((kept, reallocated), (4, 2), "rows that kept the mask and rows that reallocated it");
}

/// `0x738630` (`Blend::describe`) against the exe's `sprintf` from the dump's msvcr80: `Blend <name> max=<signed byte>` and the
/// buffer address in `eax`, on a name of several lengths and the track-maximum byte at 0, 1, 0x7F, 0x80, 0xFF.
#[test]
fn fn_00738630_blend_describe() {
    let v = load(FN_738630, "0x00738630");
    assert_eq!(v.cases.len(), 6, "the spec's six cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: this (128: the maximum byte at +0x6C), namebuf (32), text (48). Outputs: eax, text.
        let max = c.inputs[0][0x6C];
        let name = c_string(&c.inputs[1]);
        let blend = Blend::new(usize::from(max), 0).with_name(&name);
        assert_eq!(word(&c.outputs[0], 0), 0x0198_E0E8, "case {}: eax is the text buffer", c.index);
        assert_eq!(blend.describe(), c_string(&c.outputs[1]), "case {}: the text", c.index);
    }
}

/// `0x738630` with the name pointer at `+0x70` null (`00738630_null.yaml`): the runtime prints `(null)`, a blend with no name does too.
#[test]
fn fn_00738630_blend_describe_null_name() {
    let v = load(FN_738630_NULL, "0x00738630");
    assert_eq!(v.cases.len(), 2, "the spec's two cases");
    all_returned(&v.cases);
    for c in &v.cases {
        assert_eq!(word(&c.inputs[0], 0x70), 0, "case {}: the name pointer is null", c.index);
        let blend = Blend::new(usize::from(c.inputs[0][0x6C]), 0);
        assert_eq!(word(&c.outputs[0], 0), 0x0198_E0E8, "case {}: eax is the text buffer", c.index);
        assert_eq!(blend.describe(), c_string(&c.outputs[1]), "case {}: the text", c.index);
    }
}

/// `0x738660` (`Blend::describe_track`) against the exe's `sprintf("Track weight=%.3f")` from the dump's msvcr80, on the weight
/// and eased weight over the float edge values and seeded values, active index 0 and 1.
#[test]
fn fn_00738660_track_describe() {
    let v = load(FN_738660, "0x00738660");
    all_returned(&v.cases);
    assert_eq!(v.cases.len(), 90, "the spec's cases");
    compare_track_describe(&v.cases);
}

/// `0x738660` on the cases where the C runtime's `%.3f` and Rust's `{:.3}` differ (`00738660_round.yaml`): exact ties at the
/// fourth decimal, values either side of 0.0005 and 0.9995, tiny values, a carry into a new digit, and magnitudes past the
/// runtime's 17 digits.
#[test]
fn fn_00738660_track_describe_round() {
    let v = load(FN_738660_ROUND, "0x00738660");
    all_returned(&v.cases);
    assert_eq!(v.cases.len(), 54, "the spec's cases");
    compare_track_describe(&v.cases);
}

fn compare_track_describe(cases: &[mercs2_formats::fn_vectors::Case]) {
    for c in cases {
        // Inputs: this (0x40), index, track0 (0x24), track1 (0x24), text (0x80). Outputs: eax, text.
        let index = word(&c.inputs[1], 0) as usize;
        let track = |b: &[u8]| {
            let mut t = Track::free();
            t.eased = f32::from_bits(word(b, 0x10));
            t.weight = f32::from_bits(word(b, 0x14));
            t
        };
        let blend = Blend::from_state(vec![track(&c.inputs[2]), track(&c.inputs[3])], vec![0, 1], None, 0).expect("two slots");
        assert_eq!(word(&c.outputs[0], 0), 0x019C_5E10, "case {}: eax is the text buffer", c.index);
        let exe = c_string(&c.outputs[1]);
        let rust = blend.describe_track(index).expect("active index 0 or 1");
        assert_eq!(rust, exe, "case {}: weight bits 0x{:08X} eased bits 0x{:08X}", c.index, word(&c.inputs[2 + index], 0x14), word(&c.inputs[2 + index], 0x10));
    }
}

/// `0x7457D0` (`Sampler::describe`) against the exe's `sprintf` from the dump's msvcr80, with the asset word zero and non-zero.
#[test]
fn fn_007457d0_sampler_describe() {
    let v = load(FN_7457D0, "0x007457d0");
    assert_eq!(v.cases.len(), 4, "the spec's four cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: this (0x50: the asset word at +0x28), text (0x40). Outputs: eax, text.
        let mut sampler = Sampler::new();
        if word(&c.inputs[0], 0x28) != 0 {
            sampler.clip = Some(SamplerClip { hash: 0, duration: 0.0, root_speed: 0.0, events: Vec::new(), track_bones: Vec::new() });
        }
        assert_eq!(word(&c.outputs[0], 0), 0x0198_E068, "case {}: eax is the text buffer", c.index);
        assert_eq!(sampler.describe(), c_string(&c.outputs[1]), "case {}: the text", c.index);
    }
}

/// `0x745570` (`Sampler::construct`, part): the fields of the node the port has. Compared on every row: time `+0x30` (0.0), rate
/// `+0x34` and its inverse `+0x38` (1.0), the flag byte `+0x40` (`(f & 0xFB) | 3` over every input byte), and that the asset `+0x28`,
/// track map `+0x2C` and evaluation context `+0x3C` are zero. Not compared: the node header the type has no field for (`+0x00`
/// vtable, `+0x04` = 5, `+0x08` = 0xB, `+0x1C` masked with `0x80`, `+0x24` the owner word) and the bind with an asset in `edx`.
#[test]
fn fn_00745570_sampler_ctor_fields() {
    let v = load(FN_745570, "0x00745570");
    assert_eq!(v.cases.len(), 38, "the spec's cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: node (0x44), owner, asset (0). Outputs: eax, node.
        let node_in = &c.inputs[0];
        let mut sampler = Sampler::new();
        sampler.flags = node_in[0x40];
        sampler.time = f32::from_bits(word(node_in, 0x30));
        sampler.rate = f32::from_bits(word(node_in, 0x34));
        sampler.inv_rate = f32::from_bits(word(node_in, 0x38));
        sampler.clip = Some(SamplerClip { hash: 1, duration: 1.0, root_speed: 1.0, events: Vec::new(), track_bones: vec![1] });
        sampler.bones = Some(vec![1]);
        sampler.track_map = vec![0];
        sampler.construct();
        let out = &c.outputs[1];
        let at = |off: usize| word(out, off);
        // The node header the type has no field for, as the exe writes it (documented here, not compared with the port).
        assert_eq!(at(0x00), 0x00BD_34B0, "case {}: the vtable word", c.index);
        assert_eq!((out[0x04], u16::from_le_bytes([out[0x08], out[0x09]])), (5, 0x0B), "case {}: type byte and word", c.index);
        assert_eq!(out[0x1C], node_in[0x1C] & 0x80, "case {}: byte +0x1C masked with 0x80", c.index);
        assert_eq!(at(0x24), word(&c.inputs[1], 0), "case {}: the owner word", c.index);
        assert_eq!(sampler.time.to_bits(), at(0x30), "case {}: time", c.index);
        assert_eq!(sampler.rate.to_bits(), at(0x34), "case {}: rate", c.index);
        assert_eq!(sampler.inv_rate.to_bits(), at(0x38), "case {}: inverse rate", c.index);
        assert_eq!(sampler.flags, out[0x40], "case {}: flags", c.index);
        assert_eq!(sampler.clip.is_none(), at(0x28) == 0, "case {}: asset", c.index);
        assert_eq!(sampler.track_map.is_empty(), at(0x2C) == 0, "case {}: track map", c.index);
        assert_eq!(sampler.bones.is_none(), at(0x3C) == 0, "case {}: evaluation context", c.index);
        assert_eq!(&out[0x40..0x44], &[sampler.flags, node_in[0x41], node_in[0x42], node_in[0x43]], "case {}: bytes next to the flags kept", c.index);
    }
}

/// `0x738320` with no mask (`00738320_nomask.yaml`): the allocation path, the count word set to the bone count and the
/// mask filled with 1.0 but the one weight.
#[test]
fn fn_00738320_nomask_set_bone_weight() {
    let v = load(FN_738320_NOMASK, "0x00738320");
    assert_eq!(v.cases.len(), 4, "the spec's four cases");
    all_returned(&v.cases);
    for c in &v.cases {
        // Inputs: track (32), blk (16), index, weight, skel (32). Outputs: track, mem (64), calls.
        let bones = word(&c.inputs[4], 16);
        let exe_mask = floats(&c.outputs[1])[..bones as usize].to_vec();
        compare_row(Row {
            case: c.index as usize,
            track_in: &c.inputs[0],
            track_out: &c.outputs[0],
            bones,
            index: word(&c.inputs[2], 0),
            weight: word(&c.inputs[3], 0),
            old_mask: None,
            exe_mask: &exe_mask,
            exe_calls: &calls(&c.outputs[2], 1),
        });
    }
}
