//! Tests of the light node's construction, bounds, registration and animation (`scene::LightNode`) against the exe's own
//! bytes (`tests/fn_vectors/`). Every test compares the whole node the exe left, word for word; the constructor and
//! `0x0066D630` tests leave out the [`support::UNPORTED`] words.

use std::collections::BTreeMap;

use mercs2_engine::scene::{
    LightBounds, LightList, LightNode, LightShape, LightViewState, PointLightNode, SpotLightNode, LIGHT_LIST_CAPACITY,
};
use mercs2_formats::fn_vectors::{End, Vectors};
use mercs2_formats::placement::LightObject;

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

    fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    pub fn f(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    fn floats<const N: usize>(b: &[u8], off: usize) -> [f32; N] {
        std::array::from_fn(|i| f(b, off + 4 * i))
    }

    fn put_word(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put_half(b: &mut [u8], off: usize, v: u16) {
        b[off..off + 2].copy_from_slice(&v.to_le_bytes());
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

    /// Lays the port node's fields over a node image at the exe's offsets. `distance` is off for a node a constructor
    /// made: the exe does not write those words.
    pub fn node_into(b: &mut [u8], n: &LightNode, distance: bool) {
        put_half(b, 0x10, n.flags);
        put_half(b, 0x12, n.flags_before);
        put_half(b, 0x14, n.visit_flags);
        put_word(b, 0x30, n.scene_stamp);
        put(b, 0x40, &n.bounds.matrix);
        put(b, 0x84, &n.bounds.centre);
        put(b, 0x90, &[n.bounds.radius]);
        put(b, 0x94, &n.bounds.min);
        put(b, 0xA0, &n.bounds.max);
        put_half(b, 0x1C0, n.query_slot);
        put_half(b, 0x1C2, n.query_write_slot);
        for (i, q) in n.queries.iter().enumerate() {
            put_word(b, 0x1C4 + 4 * i, *q);
        }
        put_word(b, 0x1D0, n.last_visible_frame);
        let s = n.state();
        assert_eq!(s.fade_clamp, n.flags >> 7 & 1 == 1, "the fade clamp is flag bit 7");
        put_half(b, 0x16, s.changed_views);
        if distance {
            put(b, 0x18, &s.distance);
        }
        put(b, 0x24, &s.fade);
        put(b, 0x1B0, &[s.fade_start, s.fade_span]);
        put(b, 0x1E4, &s.colour);
        put(b, 0x1F0, &[s.intensity]);
        put(b, 0x200, &[s.range_near, s.range_far, s.range_third]);
        put(b, 0x70, &s.position);
        match &n.shape {
            LightShape::Point(p) => {
                put_word(b, 0x1E0, 2);
                put(b, 0x210, &p.record);
            }
            LightShape::Spot(p) => {
                put_word(b, 0x1E0, 3);
                put(b, 0x60, &p.axis);
                put(b, 0x20C, &[p.cone_inner, p.cone_outer]);
                put(b, 0x220, &p.record);
            }
        }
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
    fn same_word(rust: u32, exe: u32, snan: bool) -> bool {
        let q = |b: u32| if snan && b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
        q(rust) == q(exe) || (exe == 0xFFC0_0000 && rust == 0x7FC0_0000)
    }

    /// The offsets of the words where the port's image and the exe's differ.
    pub fn differing(port: &[u8], exe: &[u8], snan: bool) -> Vec<usize> {
        assert_eq!(port.len(), exe.len());
        (0..exe.len() / 4).map(|i| i * 4).filter(|&o| !same_word(word(port, o), word(exe, o), snan)).collect()
    }

    /// The words a constructor writes that no port field holds: the vtable (`+0x0`), `+0x80`, the query sphere
    /// (`+0xAC..+0xBC`), `+0x17C`, `+0x184`, `+0x190..+0x1B0`, `+0x1B8`, `+0x1BC` and the list slot (`+0x1F4`, held by
    /// [`LightList`]'s slot map).
    pub const UNPORTED: [usize; 19] = [
        0x0, 0x80, 0xAC, 0xB0, 0xB4, 0xB8, 0x17C, 0x184, 0x190, 0x194, 0x198, 0x19C, 0x1A0, 0x1A4, 0x1A8, 0x1AC, 0x1B8,
        0x1BC, 0x1F4,
    ];

    /// A made node against the exe's: every word either equals the port's field or the fill the buffer started with,
    /// except the [`UNPORTED`] words the exe writes.
    pub fn check_made(node: &LightNode, exe: &[u8], snan: bool, index: u32, vtable: u32) {
        let mut want = vec![0xCD; exe.len()];
        node_into(&mut want, node, false);
        assert_eq!(differing(&want, exe, snan), UNPORTED, "case {index}");
        assert_eq!((word(exe, 0), word(exe, 0x1F4)), (vtable, 0xFFFF_FFFF), "case {index}");
    }
}

use support::*;

/// `0x004A7120`: the point node's far range, sphere and box. 61 of 61 rows.
#[test]
fn fn_004a7120_point_light_bounds() {
    let v = load(include_str!("fn_vectors/004a7120.vec"), "0x004a7120", 61);
    for c in &v.cases {
        let (range, this) = (&c.inputs[0], &c.inputs[1]);
        let mut node = node_from(this);
        node.set_point_bounds(f(range, 0)).expect("a point light has a sphere");
        let mut want = this.clone();
        node_into(&mut want, &node, true);
        let snan = has_snan(range) || has_snan(this);
        assert_eq!(differing(&want, &c.outputs[0], snan), [0usize; 0], "case {}", c.index);
    }
}

/// `0x004A7660`: the spot node's sphere and box round the cone. 263 of 263 rows.
#[test]
fn fn_004a7660_spot_light_bounds() {
    let v = load(include_str!("fn_vectors/004a7660.vec"), "0x004a7660", 263);
    for c in &v.cases {
        let this = &c.inputs[0];
        let mut node = node_from(this);
        node.set_spot_bounds();
        let mut want = this.clone();
        node_into(&mut want, &node, true);
        assert_eq!(differing(&want, &c.outputs[0], has_snan(this)), [0usize; 0], "case {}", c.index);
    }
}

fn colour_of(b: &[u8]) -> [f32; 3] {
    [f(b, 0), f(b, 4), f(b, 8)]
}

/// `0x004A6F30` (with `0x0046E3F0`): the point node as constructed. 107 of 107 rows.
#[test]
fn fn_004a6f30_point_light_constructor() {
    let v = load(include_str!("fn_vectors/004a6f30.vec"), "0x004a6f30", 107);
    for c in &v.cases {
        // Input 0 is the node buffer, which the case does not set.
        let (colour, intensity) = (&c.inputs[1], &c.inputs[2]);
        let node = LightNode::point(colour_of(colour), f(intensity, 0)).expect("a point light has a sphere");
        check_made(&node, &c.outputs[0], has_snan(colour) || has_snan(intensity), c.index, 0x00BA_CA38);
    }
}

/// `0x004A73F0` (with `0x0046E3F0`): the spot node as constructed. 107 of 107 rows.
#[test]
fn fn_004a73f0_spot_light_constructor() {
    let v = load(include_str!("fn_vectors/004a73f0.vec"), "0x004a73f0", 107);
    for c in &v.cases {
        let (colour, intensity) = (&c.inputs[1], &c.inputs[2]);
        let node = LightNode::spot(colour_of(colour), f(intensity, 0));
        check_made(&node, &c.outputs[0], has_snan(colour) || has_snan(intensity), c.index, 0x00BA_CA80);
    }
}

/// `0x0066D630`: the node a `LightObject` row makes, with its camera fade from the wake radius. 340 of 340 rows.
#[test]
fn fn_0066d630_light_node_from_row() {
    let v = load(include_str!("fn_vectors/0066d630.vec"), "0x0066d630", 340);
    for c in &v.cases {
        let (row, wake) = (&c.inputs[1], &c.inputs[5]);
        let light = LightObject::from_payload(row);
        let node = LightNode::from_light_object(&light, f(wake, 0)).expect("a point or spot row");
        let vtable = if light.is_spot() { 0x00BA_CA80 } else { 0x00BA_CA38 };
        check_made(&node, &c.outputs[0], has_snan(row) || has_snan(wake), c.index, vtable);
        // The recorded calls: a count, then per call the stub, the return address and the node pushed.
        assert_eq!(word(&c.outputs[1], 0), 1, "case {}: the node is attached once", c.index);
    }
}

/// `0x004A70E0` with `0x0046E500` and `0x004A5D50`, the node's words and the light list. 117 of 117 rows.
#[test]
fn fn_004a70e0_light_registration_into_the_list() {
    let v = load(include_str!("fn_vectors/004a70e0.vec"), "0x004a70e0", 117);
    for c in &v.cases {
        let (this, scene, n0, n1) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let (entries, count, handle) = (&c.inputs[4], &c.inputs[5], word(&c.inputs[8], 0));
        let (h0, h1) = (word(entries, 0), word(entries, 4));
        assert_eq!(word(count, 0), 2, "case {}", c.index);
        let mut list = LightList { entries: [0; LIGHT_LIST_CAPACITY], count: 2 };
        for i in 0..4 {
            list.entries[i] = word(entries, 4 * i);
        }
        let mut slots = BTreeMap::from([
            (h0, word(n0, 0x1F4) as i32),
            (h1, word(n1, 0x1F4) as i32),
            (handle, word(this, 0x1F4) as i32),
        ]);
        let mut node = node_from(this);
        // The exe posts the node once on a new scene and not otherwise: the recorded calls' count.
        assert_eq!(word(&c.outputs[5], 0), u32::from(word(scene, 12) != node.scene_stamp), "case {} posts", c.index);
        assert!(node.register(word(scene, 12), handle, &mut list, &mut slots), "case {}", c.index);
        let mut want = this.clone();
        node_into(&mut want, &node, true);
        want[0x1F4..0x1F8].copy_from_slice(&slots[&handle].to_le_bytes());
        assert_eq!(differing(&want, &c.outputs[0], false), [0usize; 0], "case {}", c.index);
        for (h, before, after) in [(h0, n0, &c.outputs[1]), (h1, n1, &c.outputs[2])] {
            let mut want = before.clone();
            want[0x1F4..0x1F8].copy_from_slice(&slots[&h].to_le_bytes());
            assert_eq!(differing(&want, after, false), [0usize; 0], "case {}", c.index);
        }
        let port: Vec<u8> = list.entries[..4].iter().flat_map(|e| e.to_le_bytes()).collect();
        assert_eq!(differing(&port, &c.outputs[3], false), [0usize; 0], "case {}", c.index);
        assert_eq!(list.count as u32, word(&c.outputs[4], 0), "case {}", c.index);
    }
}

/// `0x004A80D0`: a light animation's scales written to the row and applied to the node. 324 of 324 rows.
#[test]
fn fn_004a80d0_light_animation_on_the_node() {
    let v = load(include_str!("fn_vectors/004a80d0.vec"), "0x004a80d0", 324);
    for c in &v.cases {
        let (state, row, this) = (&c.inputs[1], &c.inputs[2], &c.inputs[3]);
        // With the state's span 0 and its at-state 0, `0x004A7F40` gives the three `most` floats.
        assert_eq!((word(state, 0x18), word(state, 0x24)), (0, 0), "case {}", c.index);
        let scales = [f(state, 0x0C), f(state, 0x10), f(state, 0x14)];
        let mut light = LightObject::from_payload(row);
        let mut node = node_from(this);
        node.animate(&mut light, scales).expect("a point light has a sphere");
        let snan = has_snan(state) || has_snan(row) || has_snan(this);
        let mut want = this.clone();
        node_into(&mut want, &node, true);
        assert_eq!(differing(&want, &c.outputs[0], snan), [0usize; 0], "case {}", c.index);
        let mut want = row.clone();
        for (i, v) in light.params.iter().enumerate() {
            want[16 + 4 * i..20 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        assert_eq!(differing(&want, &c.outputs[1], snan), [0usize; 0], "case {}", c.index);
    }
}
