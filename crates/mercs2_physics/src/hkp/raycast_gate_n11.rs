//! Table gates of the shape ray cast ([`super::raycast`]) and the cell table's slot rule
//! ([`super::ground::CellTable::slot_of`]) against the executable's own bytes, on synthetic shapes (no
//! game geometry; the gates on the real terrain cells are `mercs2_engine`'s retail tests).
//!
//! The tables (`gate_data/n11_raycast/`) are made by the generators in the notes repo's
//! [`havok_contact/n11/gate/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/gate/),
//! which execute the exe's bytes in the N11 emulator
//! ([`n11/gates/n11_common.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/gates/n11_common.py))
//! and compare every row with the transcription `n11/transcriptions/raycast.py`:
//!
//! - `tri.bin` ([`tri_table.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/gate/tri_table.py)):
//!   7,980 rows of `hkpTriangleShape` castRay `0x8ABD80`, sampled by seed 71 from the 21,735 of
//!   `n11/gates/gate_tri.py` seed 31 (every category; all 21,735 matched the transcription and the kept
//!   rows were executed again); `tri_neg_{eps_zero,neg_zero,no_flip}.bin` its negative controls;
//! - `tri_len2.bin` ([`tri_len2.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/gate/tri_len2.py)):
//!   2,331 rays built so that the three associations of each of the triangle's two sums of squares (|n|²
//!   for the edge tolerance, `0x8ABF51`; the normal's L2, `0x8AC1AC`) give different answers; the exe
//!   answers as (nx² + ny²) + nz² and (n0² + n1²) + n2² on every row, and `tri_neg_{len2,l2}_{a,b}.bin`
//!   are the exe with its three loads permuted into each other association;
//! - `mopp_synth.bin` ([`mopp_synth_table.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/gate/mopp_synth_table.py)):
//!   1,876 rays on 324 synthetic MOPP programs over three synthetic `WpMeshShape16` (`0xA12640` →
//!   `0xA4AC90` → `0xA49B10` → `0x725600` → `0x8ABD80`), every opcode class the VM dispatches; per row
//!   the result, the opcodes dispatched, the keys fetched in order and the triangle calls;
//!   `mopp_synth_neg_{chunk_or,visit_order}.bin` its negative controls;
//! - `cell_slot.bin` ([`cell_slot_table.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n11/gate/cell_slot_table.py)):
//!   `FUN_00442030` on 959 boxes, the dword it writes into the table.
//!
//! A negative control is the same rows executed from the exe's bytes with one constant or instruction
//! changed, holding only the rows whose answer changes; the port must differ from it on every one.

use super::ground::CellTable;
use super::raycast::{cast_ray, triangle_cast_ray, CastRay, RayInput, RayOutput, RayTrace, NO_KEY};
use super::shape::{Aabb, MoppBvTreeShape};
use mercs2_formats::havok::{MeshShape, MeshSubpart, MeshTriangle};
use mercs2_formats::mopp::MoppInfo;

/// The output's normal and keys before a row's call (the generators' `0x7FA00010..13` and
/// `0x10000000·(k + 1) + k`), and the w lane the triangle generator fills its vertices with.
const NORMAL_BEFORE: [u32; 4] = [0x7FA0_0010, 0x7FA0_0011, 0x7FA0_0012, 0x7FA0_0013];
const TRI_KEYS_BEFORE: [u32; 8] = [0x1000_0000, 0x2000_0001, 0x3000_0002, 0x4000_0003, 0x5000_0004, 0x6000_0005, 0x7000_0006, 0x8000_0007];
const VERTEX_W: u32 = 0x7FA0_BEEF;

/// A little-endian table reader, shared with the N12 gates (`world_cast_gate_n12`).
pub(super) struct Reader<'a>(pub(super) &'a [u8]);

impl Reader<'_> {
    pub(super) fn bytes(&mut self, n: usize) -> &[u8] {
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }
    pub(super) fn u8(&mut self) -> u8 {
        self.bytes(1)[0]
    }
    pub(super) fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.bytes(2).try_into().expect("two bytes"))
    }
    pub(super) fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.bytes(4).try_into().expect("four bytes"))
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.bytes(8).try_into().expect("eight bytes"))
    }
    pub(super) fn f32(&mut self) -> f32 {
        f32::from_bits(self.u32())
    }
    pub(super) fn u32s<const N: usize>(&mut self) -> [u32; N] {
        std::array::from_fn(|_| self.u32())
    }
    pub(super) fn name(&mut self) -> String {
        let n = self.u8() as usize;
        String::from_utf8(self.bytes(n).to_vec()).expect("an ASCII name")
    }
    /// The magic, the version 1 and the row count.
    pub(super) fn header(&mut self, magic: &[u8; 4]) -> usize {
        assert_eq!(self.bytes(4), magic);
        assert_eq!(self.u32(), 1, "table version");
        self.u32() as usize
    }
}

/// FNV-1a 64, the generators' hash of an op or key list.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3))
}

fn fnv_keys(keys: &[u32]) -> u64 {
    fnv(&keys.iter().flat_map(|k| k.to_le_bytes()).collect::<Vec<u8>>())
}

/// A castRay's answer as the tables hold it: hkBool, hitFraction, normal, shapeKeys, shapeKeyIndex.
type Answer = (bool, u32, [u32; 4], [u32; 8], u8);

fn answer(hit: bool, out: &RayOutput) -> Answer {
    (hit, out.hit_fraction.to_bits(), out.normal.map(f32::to_bits), out.shape_keys, out.shape_key_index as u8)
}

fn read_answer(r: &mut Reader) -> Answer {
    (r.u8() != 0, r.u32(), r.u32s(), r.u32s(), r.u8())
}

/// One triangle row: category, the triangle, the input, the output before, and the exe's answer.
struct TriRow {
    category: String,
    vertices: [[f32; 4]; 3],
    input: RayInput<'static>,
    before: RayOutput,
    want: Answer,
}

fn tri_rows(table: &[u8]) -> Vec<TriRow> {
    let mut r = Reader(table);
    let n = r.header(b"N11T");
    let cats: Vec<String> = (0..r.u32()).map(|_| r.name()).collect();
    let rows = (0..n)
        .map(|_| {
            let category = cats[r.u8() as usize].clone();
            let w: [u32; 15] = r.u32s();
            let v = |k: usize| [f32::from_bits(w[3 * k]), f32::from_bits(w[3 * k + 1]), f32::from_bits(w[3 * k + 2]), f32::from_bits(VERTEX_W)];
            let p = |k: usize| [f32::from_bits(w[3 * k]), f32::from_bits(w[3 * k + 1]), f32::from_bits(w[3 * k + 2]), 0.0];
            let (hf, idx) = (r.f32(), r.u8());
            let before = RayOutput { normal: NORMAL_BEFORE.map(f32::from_bits), hit_fraction: hf, extra_info: NO_KEY, shape_keys: TRI_KEYS_BEFORE, shape_key_index: i32::from(idx) };
            TriRow { category, vertices: [v(0), v(1), v(2)], input: RayInput { from: p(3), to: p(4), filter_info: 0, filter: None }, before, want: read_answer(&mut r) }
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in the table", r.0.len());
    rows
}

fn tri_cast(row: &TriRow) -> Answer {
    let mut out = row.before;
    let hit = triangle_cast_ray(&row.vertices, &row.input, &mut out, None).unwrap_or_else(|e| panic!("{e}"));
    answer(hit, &out)
}

/// A negative table: the control's name and, per row it holds, the row index and the mutated exe's
/// answer.
fn negative_rows(table: &[u8]) -> (String, Vec<(usize, Answer)>) {
    let mut r = Reader(table);
    let n = r.header(b"N11N");
    let name = r.name();
    let rows = (0..n).map(|_| (r.u32() as usize, read_answer(&mut r))).collect();
    assert!(r.0.is_empty(), "{} bytes left in {name}", r.0.len());
    (name, rows)
}

/// `hkpTriangleShape` castRay against the exe on 7,980 synthetic rows: random and aimed rays from both
/// sides, edge sweeps across the tolerance band, vertices and their float neighbours, starts and ends on
/// the plane (fractions of ±0.0), rays in and parallel to the plane, zero lengths, degenerate and tiny
/// triangles, |n|² rounding to 0, the closer rule (an incoming fraction equal, one ulp off, 0), index 3,
/// NaN and infinite inputs, terrain-scale coordinates. Every bit of the answer equal.
#[test]
fn the_triangle_cast_ray_equals_the_executable() {
    let rows = tri_rows(include_bytes!("gate_data/n11_raycast/tri.bin"));
    assert_eq!(rows.len(), 7980);
    let mut hits = 0;
    for (i, row) in rows.iter().enumerate() {
        let got = tri_cast(row);
        assert_eq!(got, row.want, "row {i} ({}): the port's answer against the exe's", row.category);
        hits += usize::from(got.0);
    }
    // A start on the plane hits at −0.0 and a flipped normal's w lane is −0.0: both signs are in the table.
    assert!(rows.iter().any(|r| r.want.0 && r.want.1 == 0x8000_0000), "a hit at −0.0");
    assert!(rows.iter().any(|r| r.want.0 && r.want.2[3] == 0x8000_0000), "a flipped normal");
    assert!(hits > 1000 && hits < rows.len() - 1000, "{hits} hits");
}

/// Negative controls: the exe with its edge tolerance `[0xB570B8]` 0, its flipped w lane `[0xBEAA2C]`
/// +0.0, or its flip branch at `0x8AC182` removed answers differently on the rows each table holds, and
/// so must the port.
#[test]
fn the_triangle_cast_ray_fails_each_negative_control() {
    let rows = tri_rows(include_bytes!("gate_data/n11_raycast/tri.bin"));
    for (table, name, n) in [
        (&include_bytes!("gate_data/n11_raycast/tri_neg_eps_zero.bin")[..], "eps_zero", 665),
        (include_bytes!("gate_data/n11_raycast/tri_neg_neg_zero.bin"), "neg_zero", 648),
        (include_bytes!("gate_data/n11_raycast/tri_neg_no_flip.bin"), "no_flip", 648),
    ] {
        let (got_name, neg) = negative_rows(table);
        assert_eq!((got_name.as_str(), neg.len()), (name, n));
        for (i, mutated) in neg {
            assert_ne!(tri_cast(&rows[i]), mutated, "{name}: row {i} answers as the mutated exe");
        }
    }
}

/// The two sums of squares: on 2,331 rays the three associations of |n|² (the edge tolerance) or of the
/// normal's L2 disagree, and the port answers as the exe on every one, (nx² + ny²) + nz² and
/// (n0² + n1²) + n2². Each other association is the exe with its loads permuted, and the port fails it.
#[test]
fn the_triangle_sums_its_squares_as_the_executable() {
    let rows = tri_rows(include_bytes!("gate_data/n11_raycast/tri_len2.bin"));
    assert_eq!(rows.len(), 2331);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(tri_cast(row), row.want, "row {i} ({})", row.category);
    }
    for (table, name, n) in [
        (&include_bytes!("gate_data/n11_raycast/tri_neg_len2_a.bin")[..], "len2_a", 359),
        (include_bytes!("gate_data/n11_raycast/tri_neg_len2_b.bin"), "len2_b", 371),
        (include_bytes!("gate_data/n11_raycast/tri_neg_l2_a.bin"), "l2_a", 1161),
        (include_bytes!("gate_data/n11_raycast/tri_neg_l2_b.bin"), "l2_b", 903),
    ] {
        let (got_name, neg) = negative_rows(table);
        assert_eq!((got_name.as_str(), neg.len()), (name, n));
        for (i, mutated) in neg {
            assert_ne!(tri_cast(&rows[i]), mutated, "{name}: row {i} answers as the mutated exe");
        }
    }
}

/// The synthetic MOPP table: meshes, programs, rows.
struct MoppTable {
    shapes: Vec<MoppBvTreeShape>,
    rows: Vec<MoppRow>,
}

struct MoppRow {
    category: String,
    program: usize,
    input: RayInput<'static>,
    hit_fraction: f32,
    want: Answer,
    triangles: usize,
    ops: (usize, u64),
    keys: Vec<u32>,
}

fn mopp_table() -> MoppTable {
    let mut r = Reader(include_bytes!("gate_data/n11_raycast/mopp_synth.bin"));
    let n = r.header(b"N11M");
    let meshes: Vec<MeshShape> = (0..r.u32())
        .map(|_| {
            let radius = r.f32();
            let subparts = (0..r.u32())
                .map(|_| {
                    let origin = [r.f32(), r.f32(), r.f32(), r.f32()];
                    let scale = [r.f32(), r.f32(), r.f32(), r.f32()];
                    let triangles = (0..r.u32()).map(|_| MeshTriangle { indices: [r.u16(), r.u16(), r.u16()], extrusion: r.u16() }).collect();
                    MeshSubpart { origin, scale, triangles, aabb_vertices: Vec::new() }
                })
                .collect();
            let pool = (0..r.u32()).map(|_| [r.u16(), r.u16(), r.u16()]).collect();
            MeshShape { disable_welding: 0, radius, subparts, pool }
        })
        .collect();
    let shapes = (0..r.u32())
        .map(|_| {
            let mut code = vec![0u8; r.u32() as usize];
            for _ in 0..r.u32() {
                let (at, len) = (r.u32() as usize, r.u32() as usize);
                code[at..at + len].copy_from_slice(r.bytes(len));
            }
            let mesh = meshes[r.u8() as usize].clone();
            let info = MoppInfo { offset: [r.f32(), r.f32(), r.f32()], ints_per_unit: r.f32() };
            MoppBvTreeShape { code, info, mesh }
        })
        .collect();
    let cats: Vec<String> = (0..r.u32()).map(|_| r.name()).collect();
    let rows = (0..n)
        .map(|_| {
            let category = cats[r.u8() as usize].clone();
            let program = r.u32() as usize;
            let (from, to): ([u32; 4], [u32; 4]) = (r.u32s(), r.u32s());
            let hit_fraction = r.f32();
            let want = read_answer(&mut r);
            let triangles = r.u32() as usize;
            let ops = (r.u32() as usize, r.u64());
            let keys = (0..r.u32()).map(|_| r.u32()).collect();
            MoppRow { category, program, input: RayInput { from: from.map(f32::from_bits), to: to.map(f32::from_bits), filter_info: 0, filter: None }, hit_fraction, want, triangles, ops, keys }
        })
        .collect();
    assert!(r.0.is_empty(), "{} bytes left in the table", r.0.len());
    MoppTable { shapes, rows }
}

/// A MOPP row cast: the answer and the trace.
fn mopp_cast(t: &MoppTable, row: &MoppRow) -> (Answer, RayTrace) {
    let mut out = RayOutput { normal: NORMAL_BEFORE.map(f32::from_bits), hit_fraction: row.hit_fraction, ..RayOutput::new() };
    let mut trace = RayTrace::default();
    let hit = t.shapes[row.program].cast_ray_traced(&row.input, &mut out, Some(&mut trace)).unwrap_or_else(|e| panic!("{} program {}: {e}", row.category, row.program));
    (answer(hit, &out), trace)
}

/// The MOPP castRay against the exe on 1,876 synthetic rows: the answer, the opcodes the VM dispatched
/// (count and hash), the keys it fetched in order and the triangle calls, equal on every row.
#[test]
fn the_mopp_ray_vm_equals_the_executable() {
    let t = mopp_table();
    assert_eq!((t.shapes.len(), t.rows.len()), (324, 1876));
    let mut ops_seen = [false; 256];
    for (i, row) in t.rows.iter().enumerate() {
        let (got, trace) = mopp_cast(&t, row);
        assert_eq!(got, row.want, "row {i} ({}, program {})", row.category, row.program);
        assert_eq!(trace.keys, row.keys, "row {i} ({}): the keys fetched", row.category);
        assert_eq!((trace.ops.len(), fnv(&trace.ops)), row.ops, "row {i} ({}): the opcodes dispatched", row.category);
        assert_eq!(trace.triangles, row.triangles, "row {i} ({}): the triangle calls", row.category);
        trace.ops.iter().for_each(|&o| ops_seen[o as usize] = true);
    }
    // Every opcode class of the dispatch table, and the getChildShape fallback's keys.
    for op in [0x00u8, 0x01, 0x04, 0x05, 0x06, 0x07, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x10, 0x12, 0x13, 0x1C, 0x20, 0x22, 0x23, 0x25, 0x26, 0x28, 0x29, 0x2B, 0x30, 0x50, 0x51, 0x52, 0x53, 0x60, 0x6B] {
        assert!(ops_seen[op as usize], "opcode 0x{op:02X} dispatched");
    }
    assert!(t.rows.iter().any(|r| r.category == "fallback_tri" && r.want.0));
}

/// Negative controls: the exe with the key's chunk term added (`0xA4AAC8` `or` → `add`) or its split
/// order test inverted (`0xA49FB6` `jne` → `je`); the port differs from it on every row it holds.
#[test]
fn the_mopp_ray_vm_fails_each_negative_control() {
    let t = mopp_table();
    for (table, name, n) in [(&include_bytes!("gate_data/n11_raycast/mopp_synth_neg_chunk_or.bin")[..], "chunk_or", 12), (include_bytes!("gate_data/n11_raycast/mopp_synth_neg_visit_order.bin"), "visit_order", 666)] {
        let mut r = Reader(table);
        let rows = r.header(b"N11N");
        assert_eq!((r.name().as_str(), rows), (name, n));
        for _ in 0..rows {
            let i = r.u32() as usize;
            let mutated = (read_answer(&mut r), r.u32() as usize, (r.u32() as usize, r.u64()), (r.u32() as usize, r.u64()));
            let (got, trace) = mopp_cast(&t, &t.rows[i]);
            let port = (got, trace.triangles, (trace.ops.len(), fnv(&trace.ops)), (trace.keys.len(), fnv_keys(&trace.keys)));
            assert_ne!(port, mutated, "{name}: row {i} answers and traces as the mutated exe");
        }
        assert!(r.0.is_empty());
    }
}

/// `FUN_00442030`'s slot against the exe on 959 boxes: every slot's centre, every border and its float
/// neighbours, off-table centres whose flat index lands in the table, huge coordinates. The exe's
/// `FUN_0041E6A0` answering false (a cell without a box) writes nothing; the port registers only bodies
/// with a shape.
#[test]
fn the_cell_slot_equals_the_executable() {
    let mut r = Reader(include_bytes!("gate_data/n11_raycast/cell_slot.bin"));
    let n = r.header(b"N11S");
    let mut written = 0;
    for i in 0..n {
        let (category, b): (u8, [u32; 6]) = (r.u8(), r.u32s());
        let (wrote, slot) = (r.u8() != 0, r.u32());
        let want = wrote.then_some(slot as usize);
        if category == 1 {
            assert_eq!(want, None, "row {i}: the exe stores nothing for a cell whose box query answers false");
            continue;
        }
        let f = b.map(f32::from_bits);
        let aabb = Aabb { min: [f[0], f[1], f[2], 0.0], max: [f[3], f[4], f[5], 0.0] };
        assert_eq!(CellTable::<u32>::slot_of(&aabb), want, "row {i}: box {f:?}");
        let mut table = CellTable::<u32>::new();
        table.store(&aabb, Some(7));
        assert_eq!(table.entries().collect::<Vec<_>>(), want.map(|s| (s, 7)).into_iter().collect::<Vec<_>>());
        written += usize::from(wrote);
    }
    assert!(r.0.is_empty());
    assert_eq!((n, written), (959, 883));
}

/// The general entry: a list of one MOPP child answers as the MOPP with the list's key on top, a
/// disabled child is not cast at, and a sphere answers where the ray enters it.
#[test]
fn the_list_cast_ray_keeps_the_key_protocol() {
    use super::shape::{ChildShape, Convex, ListChild, ListShape, RootShape, SphereShape};
    let t = mopp_table();
    let row = t.rows.iter().find(|r| r.want.0 && r.category == "tree").expect("a tree row that hits");
    let mopp = t.shapes[row.program].clone();
    let list = RootShape::List(ListShape::new(vec![ListChild { shape: ChildShape::Mopp(mopp.clone()), collision_filter_info: 0 }]));
    let mut out = RayOutput { hit_fraction: row.hit_fraction, ..RayOutput::new() };
    assert!(cast_ray(&list, &row.input, &mut out).expect("the list cast"));
    let mut direct = RayOutput { hit_fraction: row.hit_fraction, ..RayOutput::new() };
    assert!(cast_ray(&mopp, &row.input, &mut direct).expect("the MOPP cast"));
    // keys: [list child 0, MOPP 0, triangle key, 0xFFFFFFFF] against the MOPP's [0, triangle key, 0xFFFFFFFF].
    assert_eq!((out.hit_fraction.to_bits(), out.normal), (direct.hit_fraction.to_bits(), direct.normal));
    assert_eq!(&out.shape_keys[..4], &[0, 0, direct.shape_keys[1], NO_KEY]);
    let mut off = ListShape::new(vec![ListChild { shape: ChildShape::Mopp(mopp), collision_filter_info: 0 }]);
    off.enabled_children[0] = 0;
    assert!(!cast_ray(&off, &row.input, &mut RayOutput::new()).expect("the list cast"));
    let sphere = RootShape::Convex(Convex::Sphere(SphereShape { radius: 1.0 }));
    // `0x8A92E0`: from 3 m before its middle to 3 m behind, the ray enters a 1 m sphere after 2 of 6 m; 2 m to the side it misses.
    let ray = |y: f32| super::raycast::RayInput { from: [-3.0, y, 0.0, 0.0], to: [3.0, y, 0.0, 0.0], filter_info: 0, filter: None };
    let mut hit = RayOutput::new();
    assert!(cast_ray(&sphere, &ray(0.0), &mut hit).expect("the sphere cast"));
    assert!((hit.hit_fraction - 1.0 / 3.0).abs() < 1e-6 && (hit.normal[0] + 1.0).abs() < 1e-6, "{hit:?}");
    assert_eq!((hit.normal[1], hit.normal[2], hit.shape_keys[0]), (0.0, 0.0, NO_KEY));
    assert!(!cast_ray(&sphere, &ray(2.0), &mut RayOutput::new()).expect("the sphere cast"));
}
