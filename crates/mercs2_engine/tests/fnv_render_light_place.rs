//! Tests of the light node's placement from its entity's transform record (`scene::LightNode::place`,
//! `scene::light_node_matrix`) and of the walk that keeps it there (`walk_update`, `register_record`) against the exe's
//! own bytes (`tests/fn_vectors/`).

use std::collections::BTreeMap;

use mercs2_core::RuntimeSceneObject;
use mercs2_engine::scene::{
    light_node_matrix, LightBounds, LightList, LightNode, LightShape, LightViewState, PointLightNode, SpotLightNode,
    LIGHT_LIST_CAPACITY,
};
use mercs2_formats::fn_vectors::{End, Vectors};

mod support {
    use super::*;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str, rows: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), rows);
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "a row did not return");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    pub fn f(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    pub fn floats<const N: usize>(b: &[u8], off: usize) -> [f32; N] {
        std::array::from_fn(|i| f(b, off + 4 * i))
    }

    fn put_word(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put(b: &mut [u8], off: usize, v: &[f32]) {
        for (i, v) in v.iter().enumerate() {
            put_word(b, off + 4 * i, v.to_bits());
        }
    }

    /// The port's node holding what the exe's node image holds: type 3 a spot, anything else a point.
    pub fn node_from(b: &[u8]) -> LightNode {
        let state = LightViewState {
            fade_clamp: b[0x10] >> 7 == 1,
            changed_views: half(b, 0x16),
            distance: floats(b, 0x18),
            fade: floats(b, 0x24),
            fade_start: f(b, 0x1B0),
            fade_span: f(b, 0x1B4),
            colour: floats(b, 0x1E4),
            intensity: f(b, 0x1F0),
            range_near: f(b, 0x200),
            range_far: f(b, 0x204),
            range_third: f(b, 0x208),
            position: floats(b, 0x70),
        };
        let bounds = LightBounds {
            matrix: floats(b, 0x40),
            centre: floats(b, 0x84),
            radius: f(b, 0x90),
            min: floats(b, 0x94),
            max: floats(b, 0xA0),
        };
        let shape = if word(b, 0x1E0) == 3 {
            LightShape::Spot(SpotLightNode {
                state,
                axis: floats(b, 0x60),
                cone_inner: f(b, 0x20C),
                cone_outer: f(b, 0x210),
                record: floats(b, 0x220),
            })
        } else {
            LightShape::Point(PointLightNode { state, record: floats(b, 0x210) })
        };
        LightNode {
            shape,
            bounds,
            flags: half(b, 0x10),
            flags_before: half(b, 0x12),
            visit_flags: half(b, 0x14),
            scene_stamp: word(b, 0x30),
            query_slot: half(b, 0x1C0),
            query_write_slot: half(b, 0x1C2),
            queries: std::array::from_fn(|i| word(b, 0x1C4 + 4 * i)),
            last_visible_frame: word(b, 0x1D0),
        }
    }

    /// Lays the words a placement or a walk can change over a node image: the matrix, the position and a spot's axis,
    /// the visit flags, the changed views and the fade window.
    pub fn changed_into(b: &mut [u8], n: &LightNode) {
        b[0x14..0x16].copy_from_slice(&n.visit_flags.to_le_bytes());
        let s = n.state();
        b[0x16..0x18].copy_from_slice(&s.changed_views.to_le_bytes());
        put(b, 0x40, &n.bounds.matrix);
        put(b, 0x70, &s.position);
        if let LightShape::Spot(spot) = &n.shape {
            put(b, 0x60, &spot.axis);
        }
        put(b, 0x1B0, &[s.fade_start, s.fade_span]);
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Whether any 4-byte word of an input is a signalling NaN.
    pub fn has_snan(b: &[u8]) -> bool {
        (0..b.len() / 4).any(|i| is_snan(word(b, i * 4)))
    }

    /// Compares one word with the port's, bit for bit, with the brief's two named exceptions: on a signalling-NaN row both
    /// NaNs are quieted (the harness keeps a signalling NaN's bits through `fld m32`, a processor quiets it), and an
    /// invalid operation's `0xFFC00000` on x86 equals the `0x7FC00000` this arm64 host gives for the same Rust (exactly
    /// that pair, nothing else).
    pub fn same_word(rust: u32, exe: u32, snan: bool) -> bool {
        let q = |b: u32| if snan && b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
        q(rust) == q(exe) || (exe == 0xFFC0_0000 && rust == 0x7FC0_0000)
    }

    /// The offsets of the words where the port's image and the exe's differ.
    pub fn differing(port: &[u8], exe: &[u8], snan: bool) -> Vec<usize> {
        assert_eq!(port.len(), exe.len());
        (0..exe.len() / 4).map(|i| i * 4).filter(|&o| !same_word(word(port, o), word(exe, o), snan)).collect()
    }
}

use support::*;

/// `0x00473FD0`: the node's matrix, position and spot axis from the transform record; nothing with the "changed" byte
/// clear. `light_node_matrix` is compared on every changed row, `place` (scale 1.0) on the changed rows of that scale.
#[test]
fn fn_00473fd0_light_node_placement() {
    let v = load(include_str!("fn_vectors/00473fd0.vec"), "0x00473fd0", 337);
    let (mut placed, mut scaled, mut skipped, mut spots) = (0, 0, 0, 0);
    for c in &v.cases {
        let (this, entry, record, exe) = (&c.inputs[0], &c.inputs[1], &c.inputs[3], &c.outputs[0]);
        if entry[4] == 0 {
            assert_eq!(this, exe, "case {}: a clear byte 4 writes nothing", c.index);
            skipped += 1;
            continue;
        }
        let snan = has_snan(record) || has_snan(&this[0x80..0x84]);
        let (position, quat) = (floats::<3>(record, 0), floats::<4>(record, 0x10));
        let matrix = light_node_matrix(position, quat, f(this, 0x80));
        for (i, m) in matrix.iter().enumerate() {
            assert!(
                same_word(m.to_bits(), word(exe, 0x40 + 4 * i), snan),
                "case {} m[{i}]: {:#010x} exe {:#010x}",
                c.index,
                m.to_bits(),
                word(exe, 0x40 + 4 * i)
            );
        }
        if f(this, 0x80).to_bits() != 1.0f32.to_bits() {
            scaled += 1;
            continue;
        }
        let mut node = node_from(this);
        node.place(position, quat);
        // The matrix first, then the two copies over rows 2 and 3, so each is compared on its own.
        for (i, m) in node.bounds.matrix.iter().enumerate() {
            assert!(same_word(m.to_bits(), word(exe, 0x40 + 4 * i), snan), "case {} bounds m[{i}]", c.index);
        }
        let mut want = this.clone();
        changed_into(&mut want, &node);
        assert_eq!(differing(&want, exe, snan), [0usize; 0], "case {}", c.index);
        placed += 1;
        spots += usize::from(matches!(node.shape, LightShape::Spot(_)));
    }
    assert!(placed > 0 && scaled > 0 && skipped > 0 && spots > 0 && spots < placed, "{placed} {scaled} {skipped} {spots}");
}

/// `0x00466A00`'s turn for one light node, the part before the registration: the whole node the exe left, and the
/// `0x0050F730` call with its `hidden` argument. 183 rows.
#[test]
fn fn_00466a00_light_node_walk_before_registration() {
    let v = load(include_str!("fn_vectors/00466a00.vec"), "0x00466a00", 183);
    let (mut shown, mut hidden, mut none) = (0, 0, 0);
    for c in &v.cases {
        let (record, this, scale) = (&c.inputs[4], &c.inputs[5], &c.inputs[7]);
        let exe = &c.outputs[0];
        let mut node = node_from(this);
        let told = node.walk_update(half(record, 0x22), f(scale, 0));
        let mut want = this.clone();
        changed_into(&mut want, &node);
        let snan = has_snan(&this[0x28..0x2C]) || has_snan(&this[0x90..0x94]);
        // The matrix, position and axis are the input's here: the walk before the registration does not write them.
        assert_eq!(differing(&want, exe, snan), [0usize; 0], "case {}", c.index);
        // The recorded calls: a count, then per call the stub's index, the return address and its two argument words
        // (both stubs declare two).
        let calls = &c.outputs[1];
        assert_eq!(calls.len(), 4 + 16 * word(calls, 0) as usize, "case {}", c.index);
        let calls: Vec<(u32, u32)> =
            (0..word(calls, 0) as usize).map(|i| (word(calls, 4 + 16 * i), word(calls, 4 + 16 * i + 12))).collect();
        // The argument is a byte: `setz cl; push ecx` (`0x466AB7..0x466ABC`) leaves the rest of the word as it was.
        let hibernate: Vec<u32> = calls.iter().filter(|k| k.0 == 0).map(|k| k.1 & 0xFF).collect();
        assert_eq!(hibernate, told.map(u32::from).into_iter().collect::<Vec<_>>(), "case {}", c.index);
        assert_eq!(calls.iter().filter(|k| k.0 == 1).count(), 1, "case {}: one registration", c.index);
        match told {
            Some(false) => shown += 1,
            Some(true) => hidden += 1,
            None => none += 1,
        }
    }
    assert!(shown > 0 && hidden > 0 && none > 0, "{shown} {hidden} {none}");
}

/// The gate of `register_record`, on the rows of `0x004A70E0`: the node is placed exactly on the rows where the exe posts
/// the job (its recorded call), and left where it is on the others.
#[test]
fn fn_004a70e0_places_the_node_when_the_job_is_posted() {
    let v = load(include_str!("fn_vectors/004a70e0.vec"), "0x004a70e0", 117);
    let (mut posted, mut not_posted) = (0, 0);
    for c in &v.cases {
        let (this, scene) = (&c.inputs[0], &c.inputs[1]);
        let mut node = node_from(this);
        let record = RuntimeSceneObject {
            pos: [1.0, 2.0, 3.0],
            stamp: word(scene, 12),
            quat: [0.0, 0.0, 0.0, 1.0],
            wake_radius: 0,
            model_instance: 0,
            render_object: 1,
            render_countdown: 0,
        };
        let mut list = LightList { entries: [0; LIGHT_LIST_CAPACITY], count: 0 };
        let mut slots = BTreeMap::new();
        let before = node.bounds.matrix.map(f32::to_bits);
        node.register_record(&record, 1, &mut list, &mut slots);
        if word(&c.outputs[5], 0) == 1 {
            assert_eq!(node.bounds.matrix, light_node_matrix(record.pos, record.quat, 1.0), "case {}", c.index);
            posted += 1;
        } else {
            assert_eq!(node.bounds.matrix.map(f32::to_bits), before, "case {}", c.index);
            not_posted += 1;
        }
    }
    assert!(posted > 0 && not_posted > 0, "{posted} {not_posted}");
}
