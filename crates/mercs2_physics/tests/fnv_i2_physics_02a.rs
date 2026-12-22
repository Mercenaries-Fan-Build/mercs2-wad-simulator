//! Job i2_physics_02a: the exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors`) against the port's
//! public items.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }
    pub fn all_returned(v: &Vectors) -> Vec<&Case> {
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
        }
        v.cases.iter().collect()
    }
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
    pub fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }
}

use mercs2_physics::hkp::contact::{ConstraintAccess, ConstraintModifier};
use mercs2_physics::hkp::epa::{closest_face_pair, FacePlane};
use mercs2_physics::hkp::ground::{ground_query, surface_state, CellTable, SURFACE_GROUND, SURFACE_NONE, SURFACE_WATER};
use mercs2_physics::hkp::narrowphase::GroupFilter;
use mercs2_physics::hkp::raycast::ray_collidable_enabled;
use mercs2_physics::hkp::shape::{Aabb, BoxShape, Convex, RootShape};
use support::{all_returned, half, load, word};

/// `0x8E0EF0` (`FUN_008e0ef0`), cdecl `(instance)`: the exe's answer in eax is the address of the chain's last atom whose child
/// has a type below 0x17, or 0 without a head. Inputs: `[0]` the instance (head at `+0x10`), `[1..=3]` the atoms a0..a2 (type
/// u16 at `+0`, child at `+0x14`). The port's item is `ConstraintAccess::innermost_modifier` on the chain of the atoms from
/// the head down to that atom; the test builds the chain from the atoms' types and checks the answer's index names the atom
/// the exe returned. Rows reach a null head, a chain of one, two and three modifiers.
#[test]
fn fn_008e0ef0_innermost_modifier() {
    let v = load(include_str!("fn_vectors/008e0ef0.vec"), "0x008e0ef0");
    let (mut null, mut lens) = (0, [0usize; 4]);
    for c in all_returned(&v) {
        let head = word(&c.inputs[0], 0x10);
        let mut modifiers: Vec<ConstraintModifier> = Vec::new();
        let mut addrs: Vec<u32> = Vec::new();
        let mut at = head;
        let mut k = 0;
        while at != 0 && k < 3 {
            let atom = &c.inputs[1 + k];
            modifiers.push(match half(atom, 0) {
                0x17 => ConstraintModifier::SoftContact { factor_a: 0.0, factor_b: 0.0 },
                0x18 => ConstraintModifier::MassChanger { factor_a: 0.0, factor_b: 0.0 },
                t => panic!("case {}: atom {k} has type {t:#x}, which the port does not hold", c.index),
            });
            addrs.push(at);
            let child_type = if k < 2 { half(&c.inputs[2 + k], 0) } else { half(&c.inputs[4], 0) };
            if child_type < 0x17 {
                break;
            }
            at = word(atom, 0x14);
            k += 1;
        }
        let mut flags = 0u8;
        let access = ConstraintAccess { modifiers: &mut modifiers, callback_request_flags: &mut flags, in_island: true, body_a: 0, body_b: 0 };
        let got = access.innermost_modifier();
        let exe = c.output_u32(0);
        match got {
            None => {
                assert_eq!(exe, 0, "case {}: the exe answers null where the port answers none", c.index);
                assert_eq!(head, 0, "case {}: only a null head gives none", c.index);
                null += 1;
            }
            Some(i) => {
                assert_eq!(exe, addrs[i], "case {}: the atom the exe returned", c.index);
                assert_eq!(half(&c.inputs[1 + i], 0), access.modifiers[i].atom_type(), "case {}: the same atom type", c.index);
                lens[i + 1] += 1;
            }
        }
    }
    assert!(null > 0 && lens[1] > 0 && lens[2] > 0 && lens[3] > 0, "null {null}, chain lengths {lens:?}");
}

/// `0x6AF230` (`FUN_006af230`), thiscall `(out, input, collidable)` with ecx 0x14 into the filter: the byte at `out` is the group
/// filter's pair test of the collidable's info (`+0x1C`) against the input's filterInfo (`+0x24`). Inputs: `[2]` the input,
/// `[3]` the collidable, `[4]` the 0xC0-byte filter (layer table at `+0x34`). Captured `[0]` the out dword: byte 0 is the
/// answer and the other three bytes stay as they were (0xCD fill).
#[test]
fn fn_006af230_ray_collidable_enabled() {
    let v = load(include_str!("fn_vectors/006af230.vec"), "0x006af230");
    let (mut yes, mut no) = (0, 0);
    for c in all_returned(&v) {
        let filter = GroupFilter { layer_table: core::array::from_fn(|i| word(&c.inputs[4], 0x34 + 4 * i)) };
        let got = ray_collidable_enabled(&filter, word(&c.inputs[2], 0x24), word(&c.inputs[3], 0x1C));
        assert_eq!(c.outputs[0][0], u8::from(got), "case {}: exe and port differ", c.index);
        assert_eq!(c.outputs[0][1..], [0xCD, 0xCD, 0xCD], "case {}: the other bytes of out are untouched", c.index);
        if got {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(yes > 20 && no > 20, "answers true {yes}, false {no}");
}

/// The stub calls of a vectors row's `calls` capture for `# stub: 0 water at=0x00480440 args=point:12,out:word,flag:word`:
/// `u32 count`, then per call `u32 stub index, u32 return address, u32 point word, 12 bytes behind point, u32 out word,
/// u32 flag word` (32 bytes). The words are the emulator's addresses; a test compares the point's bytes and the flag.
fn water_calls(calls: &[u8]) -> Vec<([u32; 3], u32)> {
    let n = word(calls, 0) as usize;
    assert_eq!(calls.len(), 4 + 32 * n, "the calls blob holds {n} calls of 32 bytes");
    (0..n)
        .map(|k| {
            let at = 4 + 32 * k;
            assert_eq!(word(calls, at), 0, "call {k} is the water stub");
            ([word(calls, at + 12), word(calls, at + 16), word(calls, at + 20)], word(calls, at + 28))
        })
        .collect()
}

/// `0x442290` (`FUN_00442290`, cdecl `(x, z, &height, &state)`, AL): the surface under (x, z). The exe runs `0x4423A0` (the ground
/// query, through `0x442100` and the box's castRay) on the cell the table at `0xE793A0` holds for slots 9..11 × 9..11 (one cell
/// for all nine), and `0x480440` (the waterline query) is a stub that answers `wet` and writes nothing, so the water height the
/// exe reads back is x itself (`# stub` header). The port's item is `surface_state` over the port's `ground_query` on the same
/// cell and a water closure answering `(wet, Some(x))`. Inputs: `[0]` x, `[1]` z, `[2]` and `[3]` the height and state out
/// buffers (empty: NULL), `[4]` the table, `[5]` the cell, `[7]` the body, `[8]` the box shape. Captured: `[0]` eax, `[1]` the
/// height, `[2]` the state, `[3]` the stub calls. Compared: AL, a written height and state bit for bit, the NULL rows' absent
/// writes, and the one water call's point (x, ground height or −4096.0, z) and flag 0. No row has a signalling NaN.
fn surface_rows(text: &str, function: &str, wet: bool) -> [usize; 3] {
    let v = load(text, function);
    let (mut counts, mut null_h, mut null_s) = ([0usize; 3], 0, 0);
    for c in all_returned(&v) {
        let (x, z) = (f32::from_bits(c.input_u32(0)), f32::from_bits(c.input_u32(1)));
        for a in [x, z] {
            assert!(!(a.is_nan() && a.to_bits() & 0x0040_0000 == 0), "case {}: no signalling NaN input", c.index);
        }
        let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        let (body, shape) = (&c.inputs[7], &c.inputs[8]);
        let origin = [f(body, 0x110), f(body, 0x114), f(body, 0x118)];
        let root = RootShape::Convex(Convex::Box(BoxShape { radius: f(shape, 0x10), half_extents: [f(shape, 0x20), f(shape, 0x24), f(shape, 0x28), f(shape, 0x2C)] }));
        let mut table = CellTable::<u32>::new();
        for slot in 0..400u32 {
            if word(&c.inputs[4], 4 * slot as usize) != 0 {
                let (ix, iz) = ((slot % 20) as f32, (slot / 20) as f32);
                let at = [(ix - 10.0) * 400.0 + 200.0, 0.0, (iz - 10.0) * 400.0 + 200.0, 0.0];
                table.store(&Aabb { min: at, max: at }, Some(slot));
            }
        }
        let cell = |_: u32| -> Result<(&RootShape, [f32; 3]), String> { Ok((&root, origin)) };
        let mut water_calls_port: Vec<([u32; 3], u8)> = Vec::new();
        let mut ground = |x: f32, z: f32| ground_query(&table, &cell, x, z, None);
        let mut water = |p: [f32; 3], flag: u8| -> Result<(bool, Option<f32>), String> {
            water_calls_port.push((p.map(f32::to_bits), flag));
            Ok((wet, wet.then_some(x)))
        };
        let got = surface_state(&mut ground, &mut water, x, z).expect("the ground query is ported");
        assert_eq!(c.output_u32(0) & 0xFF, u32::from(got.al), "case {}: AL", c.index);
        if c.inputs[2].is_empty() {
            null_h += 1;
            assert!(c.outputs[1].is_empty(), "case {}: a NULL height pointer is written through nowhere", c.index);
        } else {
            assert_eq!(word(&c.outputs[1], 0), got.height.to_bits(), "case {}: the height", c.index);
        }
        if c.inputs[3].is_empty() {
            null_s += 1;
            assert!(c.outputs[2].is_empty(), "case {}: a NULL state pointer", c.index);
        } else {
            assert_eq!(word(&c.outputs[2], 0), got.state, "case {}: the state", c.index);
        }
        let exe_calls = water_calls(&c.outputs[3]);
        assert_eq!(exe_calls.len(), 1, "case {}: the exe asks the water once", c.index);
        assert_eq!(water_calls_port.len(), 1, "case {}: the port asks the water once", c.index);
        assert_eq!((exe_calls[0].0, exe_calls[0].1), (water_calls_port[0].0, u32::from(water_calls_port[0].1)), "case {}: the water query's point and flag", c.index);
        counts[got.state as usize] += 1;
    }
    assert!(null_h > 0 && null_s > 0, "rows with a NULL height pointer ({null_h}) and a NULL state pointer ({null_s})");
    counts
}

/// `0x442290` with the water query answering wet: states 1 (water) and 0 (ground, where the ground is strictly above the
/// water) are in the generated rows, and state 2 (wet, the ground hit, the water at exactly the ground's height) in the
/// explicit row whose x is the default cell's ground height.
#[test]
fn fn_00442290_surface_state_wet() {
    let c = surface_rows(include_str!("fn_vectors/00442290.vec"), "0x00442290", true);
    assert!(c[SURFACE_WATER as usize] > 20 && c[SURFACE_GROUND as usize] > 5 && c[SURFACE_NONE as usize] > 0, "states ground {}, water {}, none {}", c[0], c[1], c[2]);
}

/// `0x943CA0` (`FUN_00943ca0`, cdecl `(polyA, polyB, &dir, &faceA, &faceB)`): the nearest face pair of two polytopes' face
/// lists and the normalized blend of their normals. Inputs: `[0]` polyA, `[1]` polyB (count at `+0x10`, faces of 0x50 bytes
/// from `+0xF70`, d at `+0x40` in a face), `[3]` and `[4]` the face-pointer slots, which start on face 0 of each polytope.
/// Captured: `[0]` dir (4 f32), `[1]` and `[2]` the slots after. The port's item is `closest_face_pair` on the faces up to
/// each count, with face 0 as the entry face for the slots; the slot after is the face's address, so its index is the
/// distance from the slot's entry value over 0x50. Compared bit for bit: the four lanes and both faces.
#[test]
fn fn_00943ca0_closest_face_pair() {
    let v = load(include_str!("fn_vectors/00943ca0.vec"), "0x00943ca0");
    let face = |poly: &[u8], k: usize| FacePlane {
        n: core::array::from_fn(|i| f32::from_bits(word(poly, 0xF70 + 0x50 * k + 4 * i))),
        d: f32::from_bits(word(poly, 0xFB0 + 0x50 * k)),
    };
    let (mut none_a, mut some_a, mut some_b, mut counts) = (0, 0, 0, [0usize; 4]);
    for c in all_returned(&v) {
        let (pa, pb) = (&c.inputs[0], &c.inputs[1]);
        let (na, nb) = (word(pa, 0x10) as usize, word(pb, 0x10) as usize);
        let a: Vec<FacePlane> = (0..na).map(|k| face(pa, k)).collect();
        let b: Vec<FacePlane> = (0..nb).map(|k| face(pb, k)).collect();
        let got = closest_face_pair(&a, &b, &face(pa, 0), &face(pb, 0)).expect("no row takes a square root the model lacks");
        for (k, lane) in got.dir.iter().enumerate() {
            assert_eq!(word(&c.outputs[0], 4 * k), lane.to_bits(), "case {} dir lane {k}", c.index);
        }
        let index = |after: &[u8], before: &[u8]| (word(after, 0).wrapping_sub(word(before, 0)) / 0x50) as usize;
        let (ea, eb) = (index(&c.outputs[1], &c.inputs[3]), index(&c.outputs[2], &c.inputs[4]));
        assert_eq!(got.a.unwrap_or(0), ea, "case {} face A", c.index);
        assert_eq!(got.b.unwrap_or(0), eb, "case {} face B", c.index);
        if got.a.is_none() {
            none_a += 1;
        } else {
            some_a += 1;
        }
        some_b += usize::from(got.b.is_some());
        counts[na] += 1;
    }
    assert!(none_a > 0 && some_a > 10 && some_b > 10 && counts.iter().all(|&n| n > 0), "no pair {none_a}, with a pair A {some_a} B {some_b}, counts of A {counts:?}");
}

/// `0x442290` with the water query answering dry: the ground answers where it hits (state 0), else state 2.
#[test]
fn fn_00442290_surface_state_dry() {
    let c = surface_rows(include_str!("fn_vectors/00442290_dry.vec"), "0x00442290", false);
    assert!(c[SURFACE_GROUND as usize] > 20 && c[SURFACE_NONE as usize] > 5 && c[SURFACE_WATER as usize] == 0, "states ground {}, water {}, none {}", c[0], c[1], c[2]);
}
