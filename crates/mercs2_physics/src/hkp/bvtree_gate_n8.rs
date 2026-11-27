//! Table gates of the bv-tree branch of agent3 #9 ([`super::narrowphase`]) against the listing
//! interpreter: `hkpTriangleShape::getAabb` `0x8AAC10`, the discrete per-key record of the tree branch
//! (`FUN_00927710` `0x928264`..`0x9285F1`), and the `WpMeshShape16` container's getNextKey `0x7255B0`
//! and getNumChildShapes `0x725590`.
//!
//! No capture holds an entry of this branch
//! ([`bvtree_branch.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/bvtree_branch.md)
//! §8), so these tables are its only gate against the exe. Every expected word is what the listing
//! interpreter `x86mini.py` left in memory or in `eax` after executing the objdump listing of the
//! function in `mercs2_unpacked.exe` (pc-v10, sha256 `8c179a99…bc7ba`), x87 arithmetic exact-rational
//! and rounded at precision control 53, every `fstp dword` rounded to f32, `fistp` to nearest even.
//! No expected word comes from a transcription of a function. The generator `gate_tables_n8.py`
//! wrote the inputs, ran the interpreter and wrote the tables (`index.txt`: each table's function, row
//! count and command); its run compared every row of the getAabb and record tables with the reference
//! `ref_n8.py`, 0 mismatches. The generator and the listings it runs are in the notes repo's
//! [`havok_contact/n8/gate/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/havok_contact/n8/gate).
//! The interpreter refuses NaN and infinity loads, so no row holds one.

use super::aabb::quantize;
use super::input::CollisionInput;
use super::narrowphase::hit_record;
use super::shape::{collection_next_key, Aabb, TriangleShape, WELDING_TYPE_NONE};
use super::shape_gate_n5::{gate_with, Cursor};
use super::world::StepInfo;
use mercs2_formats::havok::{MeshShape, MeshSubpart, MeshTriangle};

const INDEX: &str = include_str!("gate_data/n8_bvtree/index.txt");

fn gate(file: &'static str, text: &str, f: impl FnMut(&mut Cursor) -> Vec<u32>) {
    gate_with(INDEX, &[], file, text, f);
}

/// `n c0 .. c(n-1)`: a mesh of `n` subparts with those triangle counts (the words the two container
/// functions read: `[this+0x10]` and each record's `+0x24`).
fn mesh(c: &mut Cursor) -> MeshShape {
    let n = c.word();
    let subparts = (0..n).map(|_| MeshSubpart { origin: [0.0; 4], scale: [1.0; 4], triangles: vec![MeshTriangle { indices: [0; 3], extrusion: 0 }; c.word() as usize], aabb_vertices: Vec::new() }).collect();
    MeshShape { disable_welding: 0, radius: 0.0, subparts, pool: Vec::new() }
}

/// `0x8AAC10` (`tri_getaabb.txt`): [`TriangleShape::get_aabb`]. The welding words and isExtruded are
/// not read by the function.
#[test]
fn triangle_get_aabb() {
    gate("tri_getaabb.txt", include_str!("gate_data/n8_bvtree/tri_getaabb.txt"), |c| {
        let tri = TriangleShape { radius: c.f(), welding_info: 0, welding_type: WELDING_TYPE_NONE, is_extruded: false, vertices: [c.v4(), c.v4(), c.v4()], extrusion: c.v4() };
        let a = tri.get_aabb(&c.transform(), c.f());
        a.min.into_iter().chain(a.max).map(f32::to_bits).collect()
    });
}

/// `0x928264`..`0x9285F1` (`hit_record.txt`): [`hit_record`] gives the record's words `+0x00`..`+0x18`.
/// The eighth word, Q of max.w at `+0x1C`, is not part of the port's record (nothing reads it); the
/// row's is compared with [`quantize`] of the same lane.
#[test]
fn tree_branch_hit_record() {
    gate("hit_record.txt", include_str!("gate_data/n8_bvtree/hit_record.txt"), |c| {
        let input = CollisionInput { tolerance: 0.0, aabb32_offset_low: c.v4(), aabb32_offset_high: c.v4(), aabb32_scale: c.v4(), step_info: StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 0.0, inv_delta_time: 0.0 }, flag68: 0 };
        let aabb = Aabb { min: c.v4(), max: c.v4() };
        let r = hit_record(&input, &aabb, c.word());
        vec![r.min[0], r.min[1], r.min[2], r.key, r.max[0], r.max[1], r.max[2], quantize(aabb.max[3], input.aabb32_offset_high[3], input.aabb32_scale[3])]
    });
}

/// `0x7255B0` (`mesh_next_key.txt`): [`collection_next_key`].
#[test]
fn mesh_container_next_key() {
    gate("mesh_next_key.txt", include_str!("gate_data/n8_bvtree/mesh_next_key.txt"), |c| {
        let m = mesh(c);
        vec![collection_next_key(&m, c.word())]
    });
}

/// `0x725590` (`mesh_num_child_shapes.txt`): `MeshShape::num_triangles`, the count the caller of
/// `FUN_00926900` sizes its record buffer by (`0x9286DC`..`0x92870A`).
#[test]
fn mesh_container_num_child_shapes() {
    gate("mesh_num_child_shapes.txt", include_str!("gate_data/n8_bvtree/mesh_num_child_shapes.txt"), |c| {
        let n = mesh(c).num_triangles();
        vec![u32::try_from(n).unwrap_or_else(|_| panic!("{n} triangles"))]
    });
}
