//! The collision shapes of the boat-against-terrain path as the pc-v10 executable holds them, with the
//! virtuals the narrowphase calls on them: the list shape (Pandemic's subclass of `hkpListShape`,
//! vtable `0xBA8C44`, container vtable `0xBA8C6C`), `hkpConvexVerticesShape` (vtable `0xB578FC`) in its
//! padded four-wide vertex layout, `hkpBoxShape` (`0xB56F44`), `hkpSphereShape` (`0xB56F9C`),
//! `hkpCapsuleShape` (`0xB5701C`), the wrappers `hkpConvexTranslateShape` (`0xB584B4`) and
//! `hkpConvexTransformShape` (`0xB58594`), `hkpMoppBvTreeShape` (vtable `0xB6C588`) over Pandemic's
//! `WpMeshShape16` triangle collection (vtable `0xBD23E0`, container vtable `0xBD2404`), and the
//! `hkpTriangleShape` (vtable `0xB57B34`) the collection builds for one shape key; the transforms the
//! agents build (`FUN_008933D0`, `FUN_008931E0`, `FUN_00893AD0`, `0x88EA10`, `0x88EB30`,
//! `FUN_00893280`).
//!
//! Sources: [`havok_contact/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/README.md) §1.2–§1.3, `query_path.md` §3–§5 and §7, `support_and_tim.md`
//! §1 and §5 (each support, conversion and box gated there against the listing interpreter),
//! `n5/shapes.md` (the box, sphere, capsule and wrapper virtuals and setMul, gated in
//! `shape_gate_n5`), and the functions read in the asm at the addresses each item names. Every x87
//! expression follows [`super::x87`]; the SSE code of the triangle collection is plain `f32`.

use super::motion::Motion;
use super::x87::{fadd, fmul, fsub, ld, st};
use mercs2_formats::havok::{MeshShape, RawPackfile, SHAPE_KEY_SUBPART_SHIFT};
use mercs2_formats::mopp::MoppInfo;

/// An `hkVector4`: lanes x, y, z, w.
pub type Vec4 = [f32; 4];

/// An `hkTransform` as sixteen floats: `T[0..4]`, `T[4..8]`, `T[8..12]` the rotation's columns (w
/// lanes 0), `T[12..16]` the translation.
pub type Transform = [f32; 16];

/// An `hkAabb`: `+0x00` min, `+0x10` max.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: Vec4,
    pub max: Vec4,
}

/// `hkpShapeType` 2, `HK_SHAPE_SPHERE` (`FUN_008BFB60`).
pub const SHAPE_SPHERE: u8 = 2;
/// `hkpShapeType` 4, `HK_SHAPE_TRIANGLE` (`FUN_008BFB60`).
pub const SHAPE_TRIANGLE: u8 = 4;
/// `hkpShapeType` 5, `HK_SHAPE_BOX`.
pub const SHAPE_BOX: u8 = 5;
/// `hkpShapeType` 6, `HK_SHAPE_CAPSULE`.
pub const SHAPE_CAPSULE: u8 = 6;
/// `hkpShapeType` 7, `HK_SHAPE_CONVEX_VERTICES`.
pub const SHAPE_CONVEX_VERTICES: u8 = 7;
/// `hkpShapeType` 10, `HK_SHAPE_LIST`.
pub const SHAPE_LIST: u8 = 10;
/// `hkpShapeType` 11, `HK_SHAPE_MOPP`.
pub const SHAPE_MOPP: u8 = 11;
/// `hkpShapeType` 12, `HK_SHAPE_CONVEX_TRANSLATE` (the translate ctor's store at `0x8CBB14`).
pub const SHAPE_CONVEX_TRANSLATE: u8 = 12;
/// `hkpShapeType` 13, `HK_SHAPE_CONVEX_TRANSFORM` (the convex-transform ctor's store at `0x8CC4A5`).
pub const SHAPE_CONVEX_TRANSFORM: u8 = 13;
/// `hkpShapeType` 22, `HK_SHAPE_TRIANGLE_COLLECTION`.
pub const SHAPE_TRIANGLE_COLLECTION: u8 = 22;
/// `hkpShapeType` 28, `HK_SHAPE_TRANSFORM` (the transform ctor `0x8CD080`).
pub const SHAPE_TRANSFORM: u8 = 28;

/// `hkpWeldingUtility::WeldingType` 6, `WELDING_TYPE_NONE`: the type `WpMeshShape16`'s getChildShape
/// stores into every triangle (`0x725ABC`).
pub const WELDING_TYPE_NONE: u8 = 6;

/// `f32 [0xB11AD8]` = bits `0xFF7FFFEE`: the hull support's initial best dot (`0x8BAF09`).
const SUPPORT_INITIAL_BEST: u32 = 0xFF7F_FFEE;
/// The id bits every support and conversion ORs into the w lane (`0x8BB1D4`, `0x8AB246`, `0x8AB2FB`).
pub const VERTEX_ID_W_BITS: u32 = 0x3F00_0000;
/// `i32 [0xCDB250]` = {0, 1, 2, 0, 1, 2}: the triangle vertex an id converts to (`0x8AB293`).
const TRIANGLE_ID_VERTEX: [usize; 6] = [0, 1, 2, 0, 1, 2];
/// `f32 [0xCDB224]` = {0, 0, 0, 1, 1, 1}: the extrusion factor an id converts with (`0x8AB2BB`).
const TRIANGLE_ID_EXTRUSION: [f32; 6] = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
/// `f32 [0xB11AD0]` = 0: the triangle support's extrusion threshold (`0x8AB20C`) and the capsule
/// support's (`0x8A96CA`).
const ZERO_B11AD0: f32 = 0.0;
/// `f32 [0xB56EB0]`, eight entries (sx, sy, sz, 1): entry k has sx = −1 when k & 4, sy = −1 when k & 2,
/// sz = −1 when k & 1. The box conversion `0x8A8300` reads its factors at `0xB56EB0 + 8·id`
/// (`0x8A833C`..`0x8A8367`), so an even id selects entry id / 2.
const BOX_VERTEX_SIGNS: [[f32; 4]; 8] = [
    [1.0, 1.0, 1.0, 1.0],
    [1.0, 1.0, -1.0, 1.0],
    [1.0, -1.0, 1.0, 1.0],
    [1.0, -1.0, -1.0, 1.0],
    [-1.0, 1.0, 1.0, 1.0],
    [-1.0, 1.0, -1.0, 1.0],
    [-1.0, -1.0, 1.0, 1.0],
    [-1.0, -1.0, -1.0, 1.0],
];
/// The box's support-vertex count (vtable `+0x24` `0x8A8130`: `mov eax, 8`).
const BOX_SUPPORT_VERTICES: i32 = 8;
/// The sphere's (`0x8A9180`: `mov eax, 1`).
const SPHERE_SUPPORT_VERTICES: i32 = 1;
/// The capsule's (`0x8A9640`: `mov eax, 2`).
const CAPSULE_SUPPORT_VERTICES: i32 = 2;
/// The capsule's vertex ids: byte offsets from `+0x20` of vertexA (0) and vertexB (`0x10`)
/// (`0x8A96F2`, `0x8A971C`).
const CAPSULE_ID_A: u32 = 0;
const CAPSULE_ID_B: u32 = 0x10;
/// `f32 [0xBEA9AC]` = `0x7F7FFFFF`: the collection getAabb's initial min (`0x725BA9`).
const COLLECTION_AABB_INITIAL_MIN: u32 = 0x7F7F_FFFF;
/// `f32 [0xBEAA50]` = `0xFF7FFFFF`: the collection getAabb's initial max (`0x725BC9`).
const COLLECTION_AABB_INITIAL_MAX: u32 = 0xFF7F_FFFF;
/// `f32 [0xB5840C]` = `0x7EFFFFEE` and `[0xB58408]` = `0xFEFFFFEE`: the list getAabb's starting min and
/// max (`0x8C8BAF`, `0x8C8BC4`).
pub(crate) const LIST_AABB_START_MIN: u32 = 0x7EFF_FFEE;
pub(crate) const LIST_AABB_START_MAX: u32 = 0xFEFF_FFEE;

/// The convex shape's virtuals the GSK, the penetration fallback and the agents call.
pub trait ConvexShape {
    /// `+0x10` the convex radius.
    fn radius(&self) -> f32;
    /// Vtable `+0x30` getSupportingVertex(dir, out): the vertex farthest along `dir` (only dir.x/y/z
    /// are read), with w = bits(id | 0x3F000000).
    fn support(&self, dir: &Vec4) -> Vec4;
    /// Vtable `+0x34` convertVertexIdsToVertices(ids, n, out).
    fn convert_vertex_ids(&self, ids: &[u16], out: &mut [Vec4]);
    /// Vtable `+0x24`: the number of support vertices.
    fn num_support_vertices(&self) -> i32;
}

/// The w lane a support or a conversion writes for `id`.
pub fn vertex_id_w(id: u32) -> f32 {
    f32::from_bits(id | VERTEX_ID_W_BITS)
}

/// `hkpConvexVerticesShape` (vtable `0xB578FC`, 0x60 bytes; reflection `0xB6C690`).
#[derive(Clone, Debug, PartialEq)]
pub struct ConvexVerticesShape {
    /// `+0x10` radius.
    pub radius: f32,
    /// `+0x20` aabbHalfExtents (without the radius).
    pub aabb_half_extents: Vec4,
    /// `+0x30` aabbCenter.
    pub aabb_center: Vec4,
    /// `+0x40` rotatedVertices (count `+0x44`): blocks of four vertices, `[X[4], Y[4], Z[4]]`. The
    /// unused lanes of the last block are what the shape carries (copies of the last vertex in every
    /// captured hull); the support reads them and can answer their ids.
    pub rotated_vertices: Vec<[[f32; 4]; 3]>,
    /// `+0x4C` numVertices.
    pub num_vertices: i32,
    /// `+0x50` planeEquations (count `+0x54`; member 4 of the reflection table `0xB6C690`): one plane
    /// (n.x, n.y, n.z, w) per face, a point p inside where n·p + w < 0. The castRay `0x8BB7F0` reads
    /// only these.
    pub plane_equations: Vec<Vec4>,
}

impl ConvexVerticesShape {
    /// The object at packfile offset `src` (`hkpConvexVerticesShape` in PHY2's Havok 5.5 layout, the
    /// runtime layout above): radius `+16`, aabbHalfExtents `+32`, aabbCenter `+48`, rotatedVertices
    /// pointer `+64` (local fixup) and block count `+68`, numVertices `+76`, planeEquations pointer `+80`
    /// (local fixup) and count `+84`. The runtime children of the boat's list are these blocks byte for
    /// byte (README §1.3).
    pub fn from_packfile(pk: &[u8], raw: &RawPackfile, src: usize) -> Result<ConvexVerticesShape, String> {
        let obj = raw.data_pk + src;
        let v4 = |o: usize| -> Result<Vec4, String> { Ok([f32_at(pk, o)?, f32_at(pk, o + 4)?, f32_at(pk, o + 8)?, f32_at(pk, o + 12)?]) };
        let ptr = raw.lf.get(&(src + 64)).ok_or_else(|| format!("hkpConvexVerticesShape at 0x{src:x}: rotatedVertices has no local fixup"))?;
        let blocks = u32_at(pk, obj + 68)? as usize;
        let base = raw.data_pk + ptr;
        let mut rotated_vertices = Vec::with_capacity(blocks);
        for b in 0..blocks {
            let o = base + 48 * b;
            rotated_vertices.push([v4(o)?, v4(o + 16)?, v4(o + 32)?]);
        }
        let num_vertices = u32_at(pk, obj + 76)? as i32;
        if (num_vertices as usize).div_ceil(4) != blocks {
            return Err(format!("hkpConvexVerticesShape at 0x{src:x}: {num_vertices} vertices in {blocks} blocks"));
        }
        let planes = u32_at(pk, obj + 84)? as usize;
        let mut plane_equations = Vec::with_capacity(planes);
        if planes > 0 {
            let ptr = raw.lf.get(&(src + 80)).ok_or_else(|| format!("hkpConvexVerticesShape at 0x{src:x}: {planes} planeEquations without a local fixup"))?;
            for p in 0..planes {
                plane_equations.push(v4(raw.data_pk + ptr + 16 * p)?);
            }
        }
        Ok(ConvexVerticesShape { radius: f32_at(pk, obj + 16)?, aabb_half_extents: v4(obj + 32)?, aabb_center: v4(obj + 48)?, rotated_vertices, num_vertices, plane_equations })
    }

    /// The vertex of `id` (`0x8BB1BB`..`0x8BB1EB`, `0x8BB230`): lane id & 3 of block id >> 2.
    fn vertex(&self, id: u32) -> Vec4 {
        let block = self.rotated_vertices.get((id >> 2) as usize).unwrap_or_else(|| panic!("hull vertex id {id} past the {} blocks", self.rotated_vertices.len()));
        let lane = (id & 3) as usize;
        [block[0][lane], block[1][lane], block[2][lane], vertex_id_w(id)]
    }

    /// getAabb (slot 7, `0x8BB7C0` → `FUN_008BBE50`): t2 = f32(radius + tol); the rotated half extents
    /// e = f32(f32(|f32(T.c1·he.y)| + |f32(T.c0·he.x)|) + f32(|f32(T.c2·he.z)| + t2)) per lane; the
    /// centre C = T·aabbCenter (`((T0·c.x + T4·c.y) + T8·c.z) + T12`, `((T5·c.y + T1·c.x) + T9·c.z) +
    /// T13`, `((T6·c.y + T2·c.x) + T10·c.z) + T14`, w 0); max = f32(C + e), min = f32(C + (−e)).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        // x87 `FADD`s: the pad (`FADD [ESP+8]` `0x8BB7C7`) and the six-lane sums max = C + e, min = C + (−e) (`FADD`/`FADDP`
        // `0x8BC100`..`0x8BC158`), with −e the stored `FCHS` of the lane (`0x8BC05B`, `0x8BC067`, `0x8BC071`, `0x8BC07B`).
        // An invalid sum (∞ + −∞) is the real indefinite `0xFFC00000` (the exe's `e`), and its `FCHS` is `0x7FC00000`.
        let e = rotated_half_extents(t, &self.aabb_half_extents, st(fadd(ld(self.radius), ld(tolerance))));
        let c = transform_position(t, &self.aabb_center);
        let max = [0, 1, 2, 3].map(|k| st(fadd(ld(c[k]), ld(e[k]))));
        let min = [0, 1, 2, 3].map(|k| st(fadd(ld(c[k]), ld(-e[k]))));
        Aabb { min, max }
    }
}

/// The rotated half extents of the hull's `FUN_008BBE50` and the box's `0x8A8BC0` (four lanes):
/// e = f32(f32(|f32(T.c1·he.y)| + |f32(T.c0·he.x)|) + f32(|f32(T.c2·he.z)| + t2)), the absolute values
/// through f32 temporaries (exact).
fn rotated_half_extents(t: &Transform, he: &Vec4, t2: f32) -> Vec4 {
    let mut e = [0.0f32; 4];
    for k in 0..4 {
        let ca = st(fmul(ld(t[k]), ld(he[0]))).abs();
        let cb = st(fmul(ld(t[4 + k]), ld(he[1]))).abs();
        let cc = st(fadd(ld(st(fmul(ld(t[8 + k]), ld(he[2]))).abs()), ld(t2)));
        e[k] = st(fadd(ld(st(fadd(ld(cb), ld(ca)))), ld(cc)));
    }
    e
}

impl ConvexShape for ConvexVerticesShape {
    fn radius(&self) -> f32 {
        self.radius
    }

    /// `0x8BAF00` (`support_and_tim.md` §1.2): over the blocks in ascending order, dot_k =
    /// f32(f32(Z_k·d.z) + f32(f32(Y_k·d.y) + f32(d.x·X_k))); a block's lanes whose dot is strictly
    /// above the running best select one lane through the jump table at `0x8BB1F8`, which becomes the
    /// best and the id 4b + lane. Nothing above the initial best (f32 `0xFF7FFFEE`) answers id 0.
    fn support(&self, dir: &Vec4) -> Vec4 {
        let mut best = f32::from_bits(SUPPORT_INITIAL_BEST);
        let mut id = 0u32;
        if self.rotated_vertices.is_empty() {
            panic!("0x8BAF00 on a hull of no blocks reads block 0 of an empty array");
        }
        let d = [ld(dir[0]), ld(dir[1]), ld(dir[2])];
        for (b, block) in self.rotated_vertices.iter().enumerate() {
            let dot = [0, 1, 2, 3].map(|k| {
                let px = st(d[0] * ld(block[0][k]));
                let py = st(ld(block[1][k]) * d[1]);
                let s = st(ld(py) + ld(px));
                let pz = st(ld(block[2][k]) * d[2]);
                st(ld(pz) + ld(s))
            });
            // `fcom dot, best; test ah, 0x41; jne`: a bit only on "greater".
            let gt = |x: f32| x > best;
            let mask = (u32::from(gt(dot[0])) << 3) | (u32::from(gt(dot[1])) << 2) | (u32::from(gt(dot[2])) << 1) | u32::from(gt(dot[3]));
            if mask == 0 {
                continue;
            }
            let lane = select_lane(mask, &dot);
            best = dot[lane];
            id = 4 * b as u32 + lane as u32;
        }
        self.vertex(id)
    }

    /// `0x8BB230` (`ids, n, out`, `ret 0xC`): each id's vertex, w = bits(id | 0x3F000000).
    fn convert_vertex_ids(&self, ids: &[u16], out: &mut [Vec4]) {
        for (o, &id) in out.iter_mut().zip(ids) {
            *o = self.vertex(u32::from(id));
        }
    }

    /// `0x8BACB0`: `[this + 0x4C]`, numVertices.
    fn num_support_vertices(&self) -> i32 {
        self.num_vertices
    }
}

/// The hull support's lane choice for a nonzero `mask` (bit 3 lane 0 … bit 0 lane 3): the jump table
/// at `0x8BB1F8` indexed by the mask (masks above 11 take `0x8BB10C`). Single-lane masks take their
/// lane; mask 7 takes path B (`0x8BB152`), mask 11 path A (`0x8BB138`); every other mask compares
/// d0 > d1 (`0x8BB10E`, `test ah, 0x41; jne`) and takes path A on "greater", path B otherwise.
///
/// Path A (lanes 0, 2, 3; `0x8BB11F`): when !(d2 < d0) (`test ah, 5; jp`, so also unordered) the lane
/// is !(d3 < d2) ? 3 : 2 (`0x8BB144`), else !(d3 < d0) ? 3 : 0 (`0x8BB12A`).
/// Path B (lanes 1, 2, 3; `0x8BB158`): when !(d2 < d1) the lane is (d2 > d3) ? 2 : 3 (`0x8BB17C`),
/// else (d1 > d3) ? 1 : 3 (`0x8BB163`).
fn select_lane(mask: u32, d: &[f32; 4]) -> usize {
    let path_a = || if !(d[2] < d[0]) { if !(d[3] < d[2]) { 3 } else { 2 } } else if !(d[3] < d[0]) { 3 } else { 0 };
    let path_b = || if !(d[2] < d[1]) { if d[2] > d[3] { 2 } else { 3 } } else if d[1] > d[3] { 1 } else { 3 };
    match mask {
        8 => 0,
        4 => 1,
        2 => 2,
        1 => 3,
        7 => path_b(),
        11 => path_a(),
        _ => {
            if d[0] > d[1] {
                path_a()
            } else {
                path_b()
            }
        }
    }
}

/// `hkpTriangleShape` (vtable `0xB57B34`) as `WpMeshShape16`'s getChildShape `0x725600` builds it in
/// the caller's buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriangleShape {
    /// `+0x10` radius (the collection's).
    pub radius: f32,
    /// `+0x14` weldingInfo.
    pub welding_info: u16,
    /// `+0x16` weldingType.
    pub welding_type: u8,
    /// `+0x17` isExtruded.
    pub is_extruded: bool,
    /// `+0x20`, `+0x30`, `+0x40` the vertices.
    pub vertices: [Vec4; 3],
    /// `+0x50` extrusion.
    pub extrusion: Vec4,
}

impl TriangleShape {
    /// The triangle getChildShape builds for `key` (`mercs2_formats::havok::MeshShape::child_triangle`,
    /// the exe's `0x725600`).
    pub fn of_key(mesh: &MeshShape, key: u32) -> TriangleShape {
        Self::try_of_key(mesh, key).unwrap_or_else(|e| panic!("{e}"))
    }

    /// [`Self::of_key`], with the key getChildShape does not cover as an error.
    pub fn try_of_key(mesh: &MeshShape, key: u32) -> Result<TriangleShape, String> {
        let t = mesh.child_triangle(key).map_err(|e| format!("WpMeshShape16 getChildShape 0x725600: {e}"))?;
        Ok(TriangleShape { radius: t.radius, welding_info: t.welding_info, welding_type: t.welding_type, is_extruded: t.is_extruded, vertices: t.vertices, extrusion: t.extrusion })
    }

    /// Vtable `+0x38` `FUN_008AB520`, the weld of a new point: its first instructions answer 2 (accept
    /// unchanged) for weldingType 6 (`0x8AB52E`..`0x8AB539`, `0x8ABA89`). The other types' code
    /// (`0x8AB53F`..`0x8ABA88`) is not read.
    pub fn weld(&self) -> i32 {
        if self.welding_type != WELDING_TYPE_NONE {
            panic!("FUN_008AB520: weldingType {} is not covered; only {WELDING_TYPE_NONE} (WELDING_TYPE_NONE) is read", self.welding_type);
        }
        2
    }

    /// getAabb (vtable `+0x1C` `0x8AAC10`, thiscall (T, tol, out), `ret 0xC`;
    /// [`bvtree_branch.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/bvtree_branch.md)
    /// §5): t2 = f32(radius + tol) (`0x8AAC1C`..`0x8AAC2B`); a, b, c = the vertices by `0x88EA10` (w +0);
    /// per lane mn = (b > a) ? a : b and mx = (b < a) ? a : b (`0x8AAC54`..`0x8AAD5F`), then
    /// mn = (c > mn) ? mn : c and mx = (mx > c) ? mx : c (`0x8AAD62`..`0x8AAE6C`); the extrusion is added
    /// in the output frame, not turned by T: m2 = f32(ext + mn), mn = (m2 > mn) ? mn : m2
    /// (`0x8AAE6F`..`0x8AAF18`), M2 = f32(mx + ext), mx = (M2 < mx) ? mx : M2 (`0x8AAF1B`..`0x8AAFCA`);
    /// min = f32(mn − t2) and max = f32(mx + t2) on four lanes (`0x8AAFCD`..`0x8AB00E`). The second
    /// operand of each choice is also taken on equal and unordered lanes.
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        let t2 = ld(st(ld(self.radius) + ld(tolerance)));
        let [a, b, c] = self.vertices.map(|v| transform_position(t, &v));
        let ext = self.extrusion;
        let mut out = Aabb { min: [0.0; 4], max: [0.0; 4] };
        for k in 0..4 {
            let mut mn = if b[k] > a[k] { a[k] } else { b[k] };
            let mut mx = if b[k] < a[k] { a[k] } else { b[k] };
            mn = if c[k] > mn { mn } else { c[k] };
            mx = if mx > c[k] { mx } else { c[k] };
            let m2 = st(ld(ext[k]) + ld(mn));
            mn = if m2 > mn { mn } else { m2 };
            let big = st(ld(mx) + ld(ext[k]));
            mx = if big < mx { mx } else { big };
            out.min[k] = st(ld(mn) - t2);
            out.max[k] = st(ld(mx) + t2);
        }
        out
    }

    /// `0x8AB120` with the threshold it reads at `0x8AB20C` (`[0xB11AD0]`) as an argument: [`ConvexShape::support`] is this
    /// with the image's value, [`ZERO_B11AD0`]. The body is the exe's, in the exe's order; the split lets a harness run the
    /// function on the threshold each row holds (the exe reads the global, the image holds 0.0 in it).
    #[doc(hidden)]
    pub fn support_above(&self, dir: &Vec4, threshold: f32) -> Vec4 {
        let d = [ld(dir[0]), ld(dir[1]), ld(dir[2])];
        let dot = |v: &Vec4| st((ld(v[1]) * d[1] + ld(v[0]) * d[0]) + ld(v[2]) * d[2]);
        let dd = [dot(&self.vertices[0]), dot(&self.vertices[1]), dot(&self.vertices[2])];
        let mut i = if dd[1] < dd[2] { 2 } else { 1 };
        if dd[i] < dd[0] {
            i = 0;
        }
        let mut out = self.vertices[i];
        let ext = self.extrusion;
        let e = st((ld(ext[1]) * d[1] + d[0] * ld(ext[0])) + ld(ext[2]) * d[2]);
        if e > threshold {
            out = [st(ld(out[0]) + ld(ext[0])), st(ld(ext[1]) + ld(out[1])), st(ld(ext[2]) + ld(out[2])), st(ld(ext[3]) + ld(out[3]))];
            i += 3;
        }
        out[3] = vertex_id_w(i as u32);
        out
    }
}

impl ConvexShape for TriangleShape {
    fn radius(&self) -> f32 {
        self.radius
    }

    /// `0x8AB120` (`support_and_tim.md` §1.4): D_i = f32((v_i.y·d.y + v_i.x·d.x) + v_i.z·d.z);
    /// i = (D1 < D2) ? 2 : 1, then 0 when D_i < D0 (equal dots: 1, then 2, then 0); the vertex copied;
    /// with E = f32((ext.y·d.y + d.x·ext.x) + ext.z·d.z) strictly above 0 the extruded copy
    /// (f32(out.x + ext.x), f32(ext.y + out.y), f32(ext.z + out.z), f32(ext.w + out.w)) and id i + 3.
    fn support(&self, dir: &Vec4) -> Vec4 {
        self.support_above(dir, ZERO_B11AD0)
    }

    /// `0x8AB260`: v = vertex[`[0xCDB250][id]`] copied, k = `[0xCDB224][id]`;
    /// x = f32(ext.x·k + v.x), y = f32(k·ext.y + v.y), z = f32(ext.z·k + v.z), w = f32(k·ext.w + v.w),
    /// then w = bits(id | 0x3F000000).
    fn convert_vertex_ids(&self, ids: &[u16], out: &mut [Vec4]) {
        let ext = self.extrusion;
        for (o, &id) in out.iter_mut().zip(ids) {
            let i = usize::from(id);
            if i >= TRIANGLE_ID_VERTEX.len() {
                panic!("0x8AB260: triangle vertex id {id} past the 6-entry tables at 0xCDB250 / 0xCDB224");
            }
            let v = self.vertices[TRIANGLE_ID_VERTEX[i]];
            let k = ld(TRIANGLE_ID_EXTRUSION[i]);
            *o = [st(ld(ext[0]) * k + ld(v[0])), st(k * ld(ext[1]) + ld(v[1])), st(ld(ext[2]) * k + ld(v[2])), vertex_id_w(u32::from(id))];
        }
    }

    /// `0x8AAA30`: 3·(isExtruded + 1).
    fn num_support_vertices(&self) -> i32 {
        3 * (i32::from(self.is_extruded) + 1)
    }
}

/// `hkpBoxShape` (vtable `0xB56F44`, 0x30 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct BoxShape {
    /// `+0x10` radius.
    pub radius: f32,
    /// `+0x20` halfExtents. The w lane (min of x, y, z where `0x8A8150` set it) is read by none of the
    /// functions here.
    pub half_extents: Vec4,
}

impl BoxShape {
    /// The ctor `0x8A86C0(halfExtents, radius)`: the radius, the four words of `half_extents`, then
    /// halfExtents.w := y unless y > x (`fcompp; test ah, 0x41; jne`, so equal and unordered take y),
    /// else x; then z when z < that (`test ah, 5; jp`).
    pub fn new(half_extents: Vec4, radius: f32) -> BoxShape {
        let [x, y, z, _] = half_extents;
        let w = if !(y > x) { y } else { x };
        let w = if z < w { z } else { w };
        BoxShape { radius, half_extents: [x, y, z, w] }
    }

    /// The object at packfile offset `src` (PHY2's Havok 5.5 layout, the runtime layout above): radius
    /// `+16`, halfExtents `+32`.
    pub fn from_packfile(pk: &[u8], raw: &RawPackfile, src: usize) -> Result<BoxShape, String> {
        let obj = raw.data_pk + src;
        Ok(BoxShape { radius: f32_at(pk, obj + 16)?, half_extents: v4_at(pk, obj + 32)? })
    }

    /// getAabb (`+0x1C` `0x8A81D0` → `0x8A8BC0(T, &he, t2, out)`): t2 = f32(radius + tol), e the rotated
    /// half extents of [`rotated_half_extents`], then per lane max = f32(e + T.t) and
    /// min = f32(T.t + (−e)) (`0x8A8DBD`..`0x8A8E74`).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        let e = rotated_half_extents(t, &self.half_extents, st(fadd(ld(self.radius), ld(tolerance))));
        let max = [0, 1, 2, 3].map(|k| st(fadd(ld(e[k]), ld(t[12 + k]))));
        let min = [0, 1, 2, 3].map(|k| st(fadd(ld(t[12 + k]), ld(-e[k]))));
        Aabb { min, max }
    }

    /// The vtable's slot 11 (`0xB56F44 + 0x2C`, `0x8A81B0`, `ret 4`): the four words at `this + 0x20` (halfExtents, w
    /// included) copied to the out vector, each through an x87 `fld dword` / `fstp dword`.
    pub fn positive_extent(&self) -> Vec4 {
        self.half_extents.map(|x| st(ld(x)))
    }

    /// The vtable's slot 15 (`0xB56F44 + 0x3C`, `0x8A82E0`, `ret 4`): getCentre, (+0, +0, +0, +0) (`fldz`, then
    /// `fst` of the four words).
    pub fn centre(&self) -> Vec4 {
        [0.0; 4]
    }
}

impl ConvexShape for BoxShape {
    fn radius(&self) -> f32 {
        self.radius
    }

    /// `0x8A8200`: v_k = bits(he_k) XOR (bits(dir_k) & 0x80000000) on four lanes (integer ops
    /// `0x8A820E`..`0x8A8253`), so the direction's sign bit picks the sign; the id sets 8, 4, 2 for a
    /// resulting x, y, z strictly below 0 (`fcom` against `fldz`; `test ah, 5; jp`), the w lane's bit is
    /// computed and cleared by `and eax, 0xE` (`0x8A82B7`); out = (v.x, v.y, v.z, bits(id | 0x3F000000)).
    fn support(&self, dir: &Vec4) -> Vec4 {
        let v = [0, 1, 2].map(|k| f32::from_bits(self.half_extents[k].to_bits() ^ (dir[k].to_bits() & 0x8000_0000)));
        let bit = |x: f32, b: u32| if x < 0.0 { b } else { 0 };
        let id = bit(v[0], 8) | bit(v[1], 4) | bit(v[2], 2);
        [v[0], v[1], v[2], vertex_id_w(id)]
    }

    /// `0x8A8300` (`ids, n, out`, `ret 0xC`; 4-way unrolled, then a tail loop, the same per id):
    /// s = the factors at `0xB56EB0 + 8·id`, v = (f32(he.x·s.x), f32(s.y·he.y), f32(s.z·he.z)),
    /// w = bits(id | 0x3F000000). An odd id reads across two entries of the table and an id past 14
    /// past its end; the box support answers neither.
    fn convert_vertex_ids(&self, ids: &[u16], out: &mut [Vec4]) {
        let he = self.half_extents;
        for (o, &id) in out[..ids.len()].iter_mut().zip(ids) {
            if id & 1 != 0 || id > 14 {
                panic!("0x8A8300: box vertex id {id} is not one of the even ids 0..14; it reads the factors at 0xB56EB0 + 8·{id}, across or past the table's eight entries");
            }
            let s = BOX_VERTEX_SIGNS[usize::from(id / 2)];
            *o = [st(ld(he[0]) * ld(s[0])), st(ld(s[1]) * ld(he[1])), st(ld(s[2]) * ld(he[2])), vertex_id_w(u32::from(id))];
        }
    }

    /// `0x8A8130`: 8.
    fn num_support_vertices(&self) -> i32 {
        BOX_SUPPORT_VERTICES
    }
}

/// `hkpSphereShape` (vtable `0xB56F9C`, 0x20 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct SphereShape {
    /// `+0x10` radius.
    pub radius: f32,
}

impl SphereShape {
    /// The object at packfile offset `src`: radius `+16`.
    pub fn from_packfile(pk: &[u8], raw: &RawPackfile, src: usize) -> Result<SphereShape, String> {
        Ok(SphereShape { radius: f32_at(pk, raw.data_pk + src + 16)? })
    }

    /// getAabb `0x8A9220`: r = f32(radius + tol); per lane min = f32(T.t − r), max = f32(T.t + r).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        let r = ld(st(fadd(ld(self.radius), ld(tolerance))));
        Aabb { min: [0, 1, 2, 3].map(|k| st(fsub(ld(t[12 + k]), r))), max: [0, 1, 2, 3].map(|k| st(fadd(ld(t[12 + k]), r))) }
    }

    /// The vtable's slot 11 (`0xB56F9C + 0x2C`, `0x8A9200`, `ret 4`): (+0, +0, +0, +0) (`fldz`, then `fst` of the
    /// four words); the sphere has no vertex.
    pub fn positive_extent(&self) -> Vec4 {
        [0.0; 4]
    }

    /// The vtable's slot 15 (`0xB56F9C + 0x3C`, `0x8A91E0`, `ret 4`): getCentre, (+0, +0, +0, +0).
    pub fn centre(&self) -> Vec4 {
        [0.0; 4]
    }
}

impl ConvexShape for SphereShape {
    fn radius(&self) -> f32 {
        self.radius
    }

    /// `0x8A9190`: (+0, +0, +0, +0); the w word is 0, without the id bits.
    fn support(&self, _dir: &Vec4) -> Vec4 {
        [0.0; 4]
    }

    /// `0x8A91B0`: (+0, +0, +0, +0) for each of the n ids (`add ecx, −1; js`, then a do-while).
    fn convert_vertex_ids(&self, ids: &[u16], out: &mut [Vec4]) {
        for o in &mut out[..ids.len()] {
            *o = [0.0; 4];
        }
    }

    /// `0x8A9180`: 1.
    fn num_support_vertices(&self) -> i32 {
        SPHERE_SUPPORT_VERTICES
    }
}

/// `hkpCapsuleShape` (vtable `0xB5701C`, 0x40 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct CapsuleShape {
    /// `+0x10` radius.
    pub radius: f32,
    /// `+0x20` vertexA.
    pub vertex_a: Vec4,
    /// `+0x30` vertexB.
    pub vertex_b: Vec4,
}

impl CapsuleShape {
    /// The object at packfile offset `src`: radius `+16`, vertexA `+32`, vertexB `+48`.
    pub fn from_packfile(pk: &[u8], raw: &RawPackfile, src: usize) -> Result<CapsuleShape, String> {
        let obj = raw.data_pk + src;
        Ok(CapsuleShape { radius: f32_at(pk, obj + 16)?, vertex_a: v4_at(pk, obj + 32)?, vertex_b: v4_at(pk, obj + 48)? })
    }

    /// getAabb `0x8A9D70`: r = f32(radius + tol); b and a = B and A by `0x88EA10`'s grouping (the loop
    /// runs B first, `0x8A9E09`..`0x8A9E8B`; w +0); min_k = (b > a) ? a : b on four lanes (`test ah,
    /// 0x41; jne`); max.x = (a > b) ? a : b, max.y/z/w = (b < a) ? a : b (`test ah, 5; jp`), so ties and
    /// NaN take b; min = f32(min − r) on four lanes, max.xyz = f32(max + r), max.w = f32(r + max.w).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        let r = ld(st(ld(self.radius) + ld(tolerance)));
        let b = transform_position(t, &self.vertex_b);
        let a = transform_position(t, &self.vertex_a);
        let lo = [0, 1, 2, 3].map(|k| if b[k] > a[k] { a[k] } else { b[k] });
        let hi = [0, 1, 2, 3].map(|k| if k == 0 { if a[k] > b[k] { a[k] } else { b[k] } } else if b[k] < a[k] { a[k] } else { b[k] });
        Aabb { min: lo.map(|m| st(ld(m) - r)), max: [st(ld(hi[0]) + r), st(ld(hi[1]) + r), st(ld(hi[2]) + r), st(r + ld(hi[3]))] }
    }
}

impl ConvexShape for CapsuleShape {
    fn radius(&self) -> f32 {
        self.radius
    }

    /// `0x8A9680`: e = (f32(B.x − A.x), f32(B.y − A.y), f32(B.z − A.z)); dot = f32((d.y·e.y + d.x·e.x) +
    /// d.z·e.z); dot strictly below f32 `[0xB11AD0]` = 0 (`fcomp; test ah, 5; jp`, so NaN takes B) gives A
    /// with id 0, otherwise B with id `0x10` (a tie, A = B included, answers B).
    fn support(&self, dir: &Vec4) -> Vec4 {
        let (a, b) = (self.vertex_a, self.vertex_b);
        let e = [0, 1, 2].map(|k| ld(st(ld(b[k]) - ld(a[k]))));
        let dot = st((ld(dir[1]) * e[1] + ld(dir[0]) * e[0]) + ld(dir[2]) * e[2]);
        if dot < ZERO_B11AD0 {
            [a[0], a[1], a[2], vertex_id_w(CAPSULE_ID_A)]
        } else {
            [b[0], b[1], b[2], vertex_id_w(CAPSULE_ID_B)]
        }
    }

    /// `0x8A9740`: the id is a byte offset, v = the four words at `this + 0x20 + id`, then
    /// w = bits(id | 0x3F000000). The support answers only 0 (vertexA) and `0x10` (vertexB).
    fn convert_vertex_ids(&self, ids: &[u16], out: &mut [Vec4]) {
        for (o, &id) in out[..ids.len()].iter_mut().zip(ids) {
            let v = match u32::from(id) {
                CAPSULE_ID_A => self.vertex_a,
                CAPSULE_ID_B => self.vertex_b,
                _ => panic!("0x8A9740: capsule vertex id {id} is neither 0 (vertexA) nor 0x10 (vertexB); it reads the words at this + 0x20 + {id}"),
            };
            *o = [v[0], v[1], v[2], vertex_id_w(u32::from(id))];
        }
    }

    /// `0x8A9640`: 2.
    fn num_support_vertices(&self) -> i32 {
        CAPSULE_SUPPORT_VERTICES
    }
}

/// `hkpConvexTranslateShape` (vtable `0xB584B4`, 0x30 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct ConvexTranslateShape {
    /// `+0x10` radius: the child's, copied by the ctor.
    pub radius: f32,
    /// `+0x18` the child.
    pub child: Convex,
    /// `+0x20` translation.
    pub translation: Vec4,
}

impl ConvexTranslateShape {
    /// The ctor `0x8CBAF0(child, translation)`: `+0x10` = the child's `+0x10` (`0x8CBAF6`..`0x8CBB11`),
    /// the translation copied, then its w := +0 (`0x8CBB51`).
    pub fn new(child: Convex, translation: Vec4) -> ConvexTranslateShape {
        ConvexTranslateShape { radius: child.radius(), child, translation: [translation[0], translation[1], translation[2], 0.0] }
    }

    /// getAabb `0x8CBB60`: the child's getAabb under `t` unchanged; r = the translation turned by `t`
    /// ([`rotate`]'s grouping, each lane stored, `0x8CBB9C`..`0x8CBBF2`); min.xyz = f32(min + r),
    /// min.w = f32(min.w + 0), max.xyz = f32(r + max), max.w = f32(0 + max.w).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        let a = self.child.get_aabb(t, tolerance);
        let tr = self.translation;
        let r = rotate(t, &[tr[0], tr[1], tr[2]]);
        Aabb {
            min: [st(ld(a.min[0]) + ld(r[0])), st(ld(a.min[1]) + ld(r[1])), st(ld(a.min[2]) + ld(r[2])), st(ld(a.min[3]) + 0.0)],
            max: [st(ld(r[0]) + ld(a.max[0])), st(ld(r[1]) + ld(a.max[1])), st(ld(r[2]) + ld(a.max[2])), st(0.0 + ld(a.max[3]))],
        }
    }
}

impl ConvexShape for ConvexTranslateShape {
    fn radius(&self) -> f32 {
        self.radius
    }

    /// `0x8CB820`: the child's support along `dir` unchanged, then out.x = f32(out.x + t.x),
    /// out.y = f32(t.y + out.y), out.z = f32(t.z + out.z); w is the child's word.
    fn support(&self, dir: &Vec4) -> Vec4 {
        let v = self.child.support(dir);
        let t = self.translation;
        [st(ld(v[0]) + ld(t[0])), st(ld(t[1]) + ld(v[1])), st(ld(t[2]) + ld(v[2])), v[3]]
    }

    /// `0x8CB860`: the child's conversion, then per vertex xyz = f32(t + v), one add per lane
    /// (4-way unrolled `0x8CB8A0`..`0x8CB912`, tail `0x8CB923`..`0x8CB944`); w untouched.
    fn convert_vertex_ids(&self, ids: &[u16], out: &mut [Vec4]) {
        self.child.convert_vertex_ids(ids, out);
        let t = self.translation;
        for o in &mut out[..ids.len()] {
            for k in 0..3 {
                o[k] = st(ld(t[k]) + ld(o[k]));
            }
        }
    }

    /// `0x8CB6C0`: the child's `+0x24`.
    fn num_support_vertices(&self) -> i32 {
        self.child.num_support_vertices()
    }
}

/// `hkpConvexTransformShape` (vtable `0xB58594`, 0x60 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct ConvexTransformShape {
    /// `+0x10` radius: the child's, copied by the ctor.
    pub radius: f32,
    /// `+0x18` the child.
    pub child: Convex,
    /// `+0x20` the transform L (columns `+0x20`, `+0x30`, `+0x40`, translation `+0x50`).
    pub transform: Transform,
}

impl ConvexTransformShape {
    /// The ctor `0x8CC480(child, transform)`: `+0x10` = the child's `+0x10` (`0x8CC484`..`0x8CC497`); the
    /// transform copied by `0x41DE00` (the twelve rotation words by `0x41F2C0`, the four translation
    /// words, each `fld`/`fstp`).
    pub fn new(child: Convex, transform: Transform) -> ConvexTransformShape {
        ConvexTransformShape { radius: child.radius(), child, transform }
    }

    /// getAabb `0x8CC4E0`: the child's getAabb under [`set_mul`](T, L).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        self.child.get_aabb(&set_mul(t, &self.transform), tolerance)
    }
}

impl ConvexShape for ConvexTransformShape {
    fn radius(&self) -> f32 {
        self.radius
    }

    /// `0x8CCA20`: l = Lᵀ·dir = (f32((L1·d.y + L0·d.x) + L2·d.z), f32((L5·d.y + L4·d.x) + L6·d.z),
    /// f32((L8·d.x + L9·d.y) + L10·d.z), +0) (dir.w not read); v = the child's support along l; out =
    /// v by L with `0x88EA10`'s grouping, the translation inside each lane's chain
    /// (`0x8CCAB8`..`0x8CCB38`), w = v.w.
    fn support(&self, dir: &Vec4) -> Vec4 {
        let l = self.transform.map(ld);
        let d = [ld(dir[0]), ld(dir[1]), ld(dir[2])];
        let local = [st((l[1] * d[1] + l[0] * d[0]) + l[2] * d[2]), st((l[5] * d[1] + l[4] * d[0]) + l[6] * d[2]), st((l[8] * d[0] + l[9] * d[1]) + l[10] * d[2]), 0.0];
        let v = self.child.support(&local);
        let p = transform_position(&self.transform, &v);
        [p[0], p[1], p[2], v[3]]
    }

    /// `0x8CCB50`: the child's conversion, then for i = n − 1 down to 0 (a do-while, `0x8CCBF8`..
    /// `0x8CCC9A`) vertex i by L with `0x88EA10`'s grouping, w unchanged. With n = 0 the loop would
    /// transform out[−1].
    fn convert_vertex_ids(&self, ids: &[u16], out: &mut [Vec4]) {
        if ids.is_empty() {
            panic!("0x8CCB50 with n = 0: its do-while transforms out[-1]");
        }
        self.child.convert_vertex_ids(ids, out);
        for i in (0..ids.len()).rev() {
            let p = transform_position(&self.transform, &out[i]);
            out[i] = [p[0], p[1], p[2], out[i][3]];
        }
    }

    /// `0x8CC410`: the child's `+0x24`.
    fn num_support_vertices(&self) -> i32 {
        self.child.num_support_vertices()
    }
}

/// The convex shapes a body's tree holds, with their virtuals.
#[derive(Clone, Debug, PartialEq)]
pub enum Convex {
    Vertices(ConvexVerticesShape),
    Box(BoxShape),
    Sphere(SphereShape),
    Capsule(CapsuleShape),
    /// Only ever cast ([`super::cylinder`]).
    Cylinder(super::cylinder::CylinderShape),
    Translate(Box<ConvexTranslateShape>),
    Transform(Box<ConvexTransformShape>),
}

impl Convex {
    /// `+0x0C` the shape type.
    pub fn shape_type(&self) -> u8 {
        match self {
            Convex::Vertices(_) => SHAPE_CONVEX_VERTICES,
            Convex::Box(_) => SHAPE_BOX,
            Convex::Sphere(_) => SHAPE_SPHERE,
            Convex::Capsule(_) => SHAPE_CAPSULE,
            Convex::Cylinder(_) => super::cylinder::SHAPE_CYLINDER,
            Convex::Translate(_) => SHAPE_CONVEX_TRANSLATE,
            Convex::Transform(_) => SHAPE_CONVEX_TRANSFORM,
        }
    }

    /// The Havok class name.
    pub fn class_name(&self) -> &'static str {
        match self {
            Convex::Vertices(_) => "hkpConvexVerticesShape",
            Convex::Box(_) => "hkpBoxShape",
            Convex::Sphere(_) => "hkpSphereShape",
            Convex::Capsule(_) => "hkpCapsuleShape",
            Convex::Cylinder(_) => "hkpCylinderShape",
            Convex::Translate(_) => "hkpConvexTranslateShape",
            Convex::Transform(_) => "hkpConvexTransformShape",
        }
    }

    /// getAabb (vtable `+0x1C`).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        match self {
            Convex::Vertices(s) => s.get_aabb(t, tolerance),
            Convex::Box(s) => s.get_aabb(t, tolerance),
            Convex::Sphere(s) => s.get_aabb(t, tolerance),
            Convex::Capsule(s) => s.get_aabb(t, tolerance),
            Convex::Cylinder(s) => s.get_aabb(t, tolerance),
            Convex::Translate(s) => s.get_aabb(t, tolerance),
            Convex::Transform(s) => s.get_aabb(t, tolerance),
        }
    }

    fn shape(&self) -> &dyn ConvexShape {
        match self {
            Convex::Vertices(s) => s,
            Convex::Box(s) => s,
            Convex::Sphere(s) => s,
            Convex::Capsule(s) => s,
            Convex::Cylinder(s) => s,
            Convex::Translate(s) => s.as_ref(),
            Convex::Transform(s) => s.as_ref(),
        }
    }
}

impl ConvexShape for Convex {
    fn radius(&self) -> f32 {
        self.shape().radius()
    }

    fn support(&self, dir: &Vec4) -> Vec4 {
        self.shape().support(dir)
    }

    fn convert_vertex_ids(&self, ids: &[u16], out: &mut [Vec4]) {
        self.shape().convert_vertex_ids(ids, out)
    }

    fn num_support_vertices(&self) -> i32 {
        self.shape().num_support_vertices()
    }
}

/// `hkpMoppBvTreeShape` (vtable `0xB6C588`) over a `WpMeshShape16`.
#[derive(Clone, Debug, PartialEq)]
pub struct MoppBvTreeShape {
    /// `hkpMoppCode` data (`+0x10` → `+0x14`).
    pub code: Vec<u8>,
    /// `hkpMoppCode+0x10` codeInfo, which the shape's codeInfoCopy (`+0x20`) equals in retail
    /// (`mercs2_formats::mopp::query_aabb`).
    pub info: MoppInfo,
    /// `+0x34` the child collection.
    pub mesh: MeshShape,
}

impl MoppBvTreeShape {
    /// getAabb (slot 7, `0xA12520`): the child's getAabb (`[[+0x34]] + 0x1C`) with the same arguments.
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        collection_get_aabb(&self.mesh, t, tolerance)
    }
}

/// `WpMeshShape16` getAabb (slot 7, `0x725BA0`): min starts at f32 `0x7F7FFFFF` and max at `0xFF7FFFFF`
/// on all four lanes; for every subpart and every vertex of its extremal list (`+0x28`, count `+0x2C`)
/// the dequantized vertex (SSE: origin + f32(q · scale), w = origin.w + scale.w) transformed by
/// `0x88EA10`; min = (p > min) ? min : p and max = (max > p) ? max : p per lane (`comiss; ja`, so an
/// unordered lane takes p); then min.xyz −= tol and max.xyz += tol (SSE), w lanes copied.
pub fn collection_get_aabb(mesh: &MeshShape, t: &Transform, tolerance: f32) -> Aabb {
    let mut min = [f32::from_bits(COLLECTION_AABB_INITIAL_MIN); 4];
    let mut max = [f32::from_bits(COLLECTION_AABB_INITIAL_MAX); 4];
    for sp in &mesh.subparts {
        for &index in &sp.aabb_vertices {
            let q = mesh.pool.get(usize::from(index)).unwrap_or_else(|| panic!("0x725BA0: extremal vertex {index} past the {}-entry pool", mesh.pool.len()));
            let v = [sp.origin[0] + q[0] as f32 * sp.scale[0], sp.origin[1] + q[1] as f32 * sp.scale[1], sp.origin[2] + q[2] as f32 * sp.scale[2], sp.origin[3] + sp.scale[3]];
            let p = transform_position(t, &v);
            for k in 0..4 {
                min[k] = if p[k] > min[k] { min[k] } else { p[k] };
                max[k] = if max[k] > p[k] { max[k] } else { p[k] };
            }
        }
    }
    for k in 0..3 {
        min[k] -= tolerance;
        max[k] += tolerance;
    }
    Aabb { min, max }
}

/// `WpMeshShape16` container getFirstKey (container vtable `0xBD2404` `+0x08` = `0x6D5640`): 0. The
/// capture `20261021_chris-jacobs-flying-winch` holds `33 C0 C3` (`xor eax, eax; ret`) at `0x6D5640`;
/// the unpacked exe file and the capture `20261103_new-game-first-mission-start` hold a jump out of
/// the image there.
pub fn collection_first_key() -> u32 {
    0
}

/// `WpMeshShape16` container getNextKey (container vtable `0xBD2404` `+0x0C` = `0x7255B0`, thiscall
/// (key), `ret 4`): sp = key >> 24, t = (key & 0xFFFFFF) + 1; t below subpart sp's numTriangles
/// (signed, `jge` at `0x7255D7`) gives key + 1; else sp + 1 below the subpart count (signed, `jl` at
/// `0x7255E5`) gives (sp + 1) << 24 whatever that subpart's count, so an empty subpart still yields
/// its key 0; else −1. The exe reads subpart sp's record (`[this+0x0C] + 0x30·sp`, `0x7255D0`) without
/// testing sp against the count; a key past the subparts is a hard error here.
pub fn collection_next_key(mesh: &MeshShape, key: u32) -> u32 {
    let sp = (key >> SHAPE_KEY_SUBPART_SHIFT) as usize;
    let t = (key & ((1 << SHAPE_KEY_SUBPART_SHIFT) - 1)) + 1;
    let sub = mesh.subparts.get(sp).unwrap_or_else(|| panic!("0x7255B0: shape key 0x{key:08X} names subpart {sp} past the {} subparts, whose numTriangles the exe reads unchecked", mesh.subparts.len()));
    let count = |n: usize| i32::try_from(n).unwrap_or_else(|_| panic!("0x7255B0: a count of {n} does not fit the exe's signed word"));
    if (t as i32) < count(sub.triangles.len()) {
        key.wrapping_add(1)
    } else if count(sp + 1) < count(mesh.subparts.len()) {
        (sp as u32 + 1) << SHAPE_KEY_SUBPART_SHIFT
    } else {
        u32::MAX
    }
}

/// One child of the list shape: `hkpListShape::ChildInfo` (0x10 bytes; reflection `0xB6CBD8`).
#[derive(Clone, Debug, PartialEq)]
pub struct ListChild {
    /// `+0x00` shape.
    pub shape: ChildShape,
    /// `+0x04` collisionFilterInfo.
    pub collision_filter_info: u32,
}

/// The child shapes the port covers.
#[derive(Clone, Debug, PartialEq)]
pub enum ChildShape {
    Convex(Convex),
    Mopp(MoppBvTreeShape),
}

impl ChildShape {
    /// `+0x0C` the shape type.
    pub fn shape_type(&self) -> u8 {
        match self {
            ChildShape::Convex(c) => c.shape_type(),
            ChildShape::Mopp(_) => SHAPE_MOPP,
        }
    }

    /// getAabb (vtable `+0x1C`).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        match self {
            ChildShape::Convex(c) => c.get_aabb(t, tolerance),
            ChildShape::Mopp(s) => s.get_aabb(t, tolerance),
        }
    }
}

/// A body's collidable shape (`+0x10`) as the narrowphase takes it: the game's list, or a convex shape.
#[derive(Clone, Debug, PartialEq)]
pub enum RootShape {
    List(ListShape),
    Convex(Convex),
}

impl RootShape {
    /// `+0x0C` the shape type.
    pub fn shape_type(&self) -> u8 {
        match self {
            RootShape::List(_) => SHAPE_LIST,
            RootShape::Convex(c) => c.shape_type(),
        }
    }

    /// getAabb (vtable `+0x1C`).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        match self {
            RootShape::List(l) => l.get_aabb(t, tolerance),
            RootShape::Convex(c) => c.get_aabb(t, tolerance),
        }
    }
}

/// The game's list shape (vtable `0xBA8C44`, written at `0x4182BF`; Havok's `hkpListShape` layout, 0x70
/// bytes), as its container (vtable `0xBA8C6C` at `+0x10`) answers the agents.
#[derive(Clone, Debug, PartialEq)]
pub struct ListShape {
    /// `+0x18` childInfo.
    pub children: Vec<ListChild>,
    /// `+0x50` enabledChildren: bit k of word k >> 5 enables child k.
    pub enabled_children: [u32; 8],
    /// Each child's surface materials: those of the shape record of the node its userData (`+0x08`) points at. Empty for a
    /// list not built from a model.
    pub materials: Vec<Vec<u32>>,
}

impl ListShape {
    /// A list of `children` with every child enabled, as the captured lists hold (`+0x50` all
    /// `0xFFFFFFFF`, README §1.2).
    pub fn new(children: Vec<ListChild>) -> ListShape {
        ListShape { children, enabled_children: [u32::MAX; 8], materials: Vec::new() }
    }

    /// The material a hit's `surface` (the child's key, the index in its array) names: `FUN_0041D1C0` and
    /// `FUN_0041D410` on the game's list, an index past the array taking the first. 0 past the children or without any.
    pub fn material(&self, surface: [u16; 2]) -> u32 {
        let of = self.materials.get(usize::from(surface[0]));
        of.and_then(|m| m.get(usize::from(surface[1])).or(m.first())).copied().unwrap_or(0)
    }

    /// Container `+0x08` getFirstKey (`0x6D5640`, the function [`collection_first_key`] cites): 0, the
    /// first key of every list in both captures (the child caches start at key 0).
    pub fn first_key(&self) -> u32 {
        0
    }

    /// Container `+0x0C` getNextKey (`0x417600`): key + 1 while it is below the child count `+0x1C`
    /// (signed), else −1.
    pub fn next_key(&self, key: u32) -> u32 {
        let k = (key as i32).wrapping_add(1);
        if k < self.children.len() as i32 {
            k as u32
        } else {
            u32::MAX
        }
    }

    /// Container `+0x10` getCollisionFilterInfo (`0x8C8840`): childInfo[key] `+4`.
    pub fn collision_filter_info(&self, key: u32) -> u32 {
        self.child(key).collision_filter_info
    }

    /// Container `+0x14` getChildShape (`0x8C8830`): childInfo[key] `+0`.
    pub fn child(&self, key: u32) -> &ListChild {
        self.children.get(key as usize).unwrap_or_else(|| panic!("list key {key} past the {} children", self.children.len()))
    }

    /// Container `+0x18` isChildEnabled (`0x417620`): keys from 0x100 on are enabled; below, bit
    /// key & 31 of enabledChildren[key >> 5].
    pub fn is_child_enabled(&self, key: u32) -> bool {
        key >= 0x100 || self.enabled_children[(key >> 5) as usize] & (1 << (key & 31)) != 0
    }

    /// getAabb `0x8C8B20` for a list whose half extents are set (every list construction builds): min
    /// starts at f32 `0x7EFFFFEE` on four lanes and max at (`0xFEFFFFEE`, −min.y, −min.z, −min.w); per
    /// child in key order its getAabb under `t` with `tolerance`, min = (new > min) ? min : new, max =
    /// (new < max) ? max : new, lane by lane (the same rule as [`super::body::BodyList::get_aabb`]).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Aabb {
        let a = f32::from_bits(LIST_AABB_START_MIN);
        let mut out = Aabb { min: [a; 4], max: [f32::from_bits(LIST_AABB_START_MAX), -a, -a, -a] };
        for c in &self.children {
            let n = c.shape.get_aabb(t, tolerance);
            for k in 0..4 {
                out.min[k] = if n.min[k] > out.min[k] { out.min[k] } else { n.min[k] };
                out.max[k] = if n.max[k] < out.max[k] { out.max[k] } else { n.max[k] };
            }
        }
        out
    }
}

/// The world transform of a motion state (`hkMotionState` `+0x00`: the rotation's columns and the
/// translation).
pub fn motion_transform(m: &Motion) -> Transform {
    let mut t = [0.0f32; 16];
    for c in 0..3 {
        t[4 * c..4 * c + 4].copy_from_slice(&m.rotation[c]);
    }
    t[12..16].copy_from_slice(&m.translation);
    t
}

/// `0x88EA10` transformPosition(T, v) (thiscall on the output): x = f32(((T4·y + T0·x) + T8·z) + T12),
/// y = f32(((T5·y + T1·x) + T9·z) + T13), z = f32(((T2·x + T6·y) + T10·z) + T14), w = +0. The same
/// grouping is the hull getAabb's centre (`0x8BC098`..`0x8BC0F6`: `FMULP`, `FADDP`, `FMUL`, `FADD [EAX+0x30..0x38]`).
/// Every product and sum is an x87 one ([`fmul`], [`fadd`]): an invalid one (0 · ∞, ∞ − ∞) is the real indefinite
/// `0xFFC00000`, and two NaNs of different significands keep the larger.
pub fn transform_position(t: &Transform, v: &Vec4) -> Vec4 {
    let (x, y, z) = (ld(v[0]), ld(v[1]), ld(v[2]));
    let t = t.map(ld);
    [
        st(fadd(fadd(fadd(fmul(t[4], y), fmul(t[0], x)), fmul(t[8], z)), t[12])),
        st(fadd(fadd(fadd(fmul(t[5], y), fmul(t[1], x)), fmul(t[9], z)), t[13])),
        st(fadd(fadd(fadd(fmul(t[2], x), fmul(t[6], y)), fmul(t[10], z)), t[14])),
        0.0,
    ]
}

/// `0x88EB30` (ECX = out, transform, vector): the rotation of a vector, x = f32((T4·y + T0·x) + T8·z),
/// y = f32((T5·y + T1·x) + T9·z), z = f32((T2·x + T6·y) + T10·z), w = 0. `FUN_008CBB60` turns the
/// translation and `FUN_00893280` each column with the same grouping.
///
/// Each operation in `0x88EB30`'s operand order, the destination first (`x87::fadd` and `fmul`
/// propagate the destination's NaN when both operands are NaN): x = T8·z + (T0·x + T4·y),
/// y = (T5·y + T1·x) + T9·z, z = (x·T2 + y·T6) + z·T10.
pub fn rotate(t: &Transform, v: &[f32; 3]) -> [f32; 3] {
    let (x, y, z) = (ld(v[0]), ld(v[1]), ld(v[2]));
    let t = t.map(ld);
    [
        st(fadd(fmul(t[8], z), fadd(fmul(t[0], x), fmul(t[4], y)))),
        st(fadd(fadd(fmul(t[5], y), fmul(t[1], x)), fmul(t[9], z))),
        st(fadd(fadd(fmul(x, t[2]), fmul(y, t[6])), fmul(z, t[10]))),
    ]
}

/// `FUN_00893280` setMul (ECX = out; A, B; `ret 8`): out = A·B. For j = 3 (the translation), 2, 1, 0
/// (`0x8932E8`..`0x893365`) column j of out is column j of B turned by A ([`rotate`]'s grouping), w +0;
/// then out.t_k = f32(A.t_k + out.t_k) for k = 0..3 (`0x89336D`..`0x89338F`), so the translation is
/// rounded twice and out.t.w = f32(A.t.w + 0). A's and B's column w lanes are not read.
pub fn set_mul(a: &Transform, b: &Transform) -> Transform {
    let mut out = [0.0f32; 16];
    for j in [3usize, 2, 1, 0] {
        let r = rotate(a, &[b[4 * j], b[4 * j + 1], b[4 * j + 2]]);
        out[4 * j..4 * j + 3].copy_from_slice(&r);
        out[4 * j + 3] = 0.0;
    }
    for k in 0..4 {
        out[12 + k] = st(ld(a[12 + k]) + ld(out[12 + k]));
    }
    out
}

/// `FUN_008933D0(out, A, B)`: out = A⁻¹·B, which maps B-local to A-local (`query_path.md` §7). For
/// each column b of B: x = (A0·b.x + A1·b.y) + A2·b.z, y = (A5·b.y + A4·b.x) + A6·b.z,
/// z = (A8·b.x + A9·b.y) + A10·b.z, w 0, each stored; then d = f32(B.t − A.t) and the translation
/// is the same three rows of d, w 0.
pub fn a_inverse_times_b(a: &Transform, b: &Transform) -> Transform {
    let a = a.map(ld);
    let rows = |v: [f64; 3]| -> [f32; 3] {
        [st((a[0] * v[0] + a[1] * v[1]) + a[2] * v[2]), st((a[5] * v[1] + a[4] * v[0]) + a[6] * v[2]), st((a[8] * v[0] + a[9] * v[1]) + a[10] * v[2])]
    };
    let mut out = [0.0f32; 16];
    for j in [2usize, 1, 0] {
        let r = rows([ld(b[4 * j]), ld(b[4 * j + 1]), ld(b[4 * j + 2])]);
        out[4 * j..4 * j + 3].copy_from_slice(&r);
        out[4 * j + 3] = 0.0;
    }
    let d = [0, 1, 2].map(|k| ld(st(ld(b[12 + k]) - a[12 + k])));
    let r = rows(d);
    out[12..15].copy_from_slice(&r);
    out[15] = 0.0;
    out
}

/// `FUN_008931E0(out, in)`: the rigid inverse. The rotation is the transpose `FUN_00893AD0` (twelve
/// float copies, w lanes +0); n = (f32(−t.x), f32(−t.y), f32(−t.z)); out.t.k =
/// f32((R[4+k]·n.y + R[k]·n.x) + R[8+k]·n.z) with R the transposed columns; out.t.w = +0. The three products and two
/// sums of a lane are `FMULP`/`FMUL`/`FADDP` on the x87 stack (`0x89321B`..`0x893264`), so each is [`fmul`]/[`fadd`] and
/// a NaN keeps the larger significand.
pub fn inverse(t: &Transform) -> Transform {
    let mut out = [0.0f32; 16];
    for c in 0..3 {
        for r in 0..3 {
            out[4 * c + r] = t[4 * r + c];
        }
    }
    let n = [-t[12], -t[13], -t[14]].map(ld);
    let rot = out.map(ld);
    for k in 0..3 {
        out[12 + k] = st(fadd(fadd(fmul(rot[4 + k], n[1]), fmul(rot[k], n[0])), fmul(rot[8 + k], n[2])));
    }
    out[15] = 0.0;
    out
}

fn u32_at(pk: &[u8], o: usize) -> Result<u32, String> {
    pk.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| format!("packfile read at 0x{o:x} past its {} bytes", pk.len()))
}

fn f32_at(pk: &[u8], o: usize) -> Result<f32, String> {
    u32_at(pk, o).map(f32::from_bits)
}

fn v4_at(pk: &[u8], o: usize) -> Result<Vec4, String> {
    Ok([f32_at(pk, o)?, f32_at(pk, o + 4)?, f32_at(pk, o + 8)?, f32_at(pk, o + 12)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hull(vertices: &[[f32; 3]]) -> ConvexVerticesShape {
        let n = vertices.len();
        let blocks = n.div_ceil(4);
        let mut rv = vec![[[0.0f32; 4]; 3]; blocks];
        for i in 0..4 * blocks {
            // The padding lanes repeat the last vertex, as every captured hull's do.
            let v = vertices[i.min(n - 1)];
            for c in 0..3 {
                rv[i / 4][c][i % 4] = v[c];
            }
        }
        ConvexVerticesShape { radius: 0.05, aabb_half_extents: [1.0; 4], aabb_center: [0.0; 4], rotated_vertices: rv, num_vertices: n as i32, plane_equations: Vec::new() }
    }

    /// The padding lanes win ties against the last vertex (the highest lane of the earliest block that
    /// attains the maximum), so a support can answer an id past numVertices.
    #[test]
    fn the_hull_support_answers_padding_ids() {
        let h = hull(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [2.0, 0.0, 0.0]]);
        let s = h.support(&[1.0, 0.0, 0.0, 0.0]);
        assert_eq!((s[0], s[3].to_bits()), (2.0, 7 | VERTEX_ID_W_BITS));
        let s = h.support(&[0.0, 1.0, 0.0, 0.0]);
        assert_eq!(s[3].to_bits(), 2 | VERTEX_ID_W_BITS);
    }

    /// The triangle support's equal dots resolve 1, then 2, then 0, and the extruded copy is taken from
    /// the extrusion's dot sign alone.
    #[test]
    fn the_triangle_support_tie_order_and_extrusion() {
        let t = TriangleShape { radius: 0.01, welding_info: 0, welding_type: 6, is_extruded: true, vertices: [[0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]], extrusion: [0.0, -10.0, 0.0, 0.0] };
        assert_eq!(t.support(&[0.0, 1.0, 0.0, 0.0])[3].to_bits(), 1 | VERTEX_ID_W_BITS);
        let s = t.support(&[0.0, -1.0, 0.0, 0.0]);
        assert_eq!((s[1], s[3].to_bits()), (-10.0, 4 | VERTEX_ID_W_BITS));
        assert_eq!(t.num_support_vertices(), 6);
    }

    /// A transform and its rigid inverse compose to the identity within rounding.
    #[test]
    fn the_rigid_inverse_undoes_the_transform() {
        let (c, s) = (0.6f32, 0.8f32);
        let t: Transform = [c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 3.0, -2.0, 5.0, 0.0];
        let p = transform_position(&inverse(&t), &transform_position(&t, &[1.0, 2.0, 3.0, 0.0]));
        assert!((p[0] - 1.0).abs() < 1e-5 && (p[1] - 2.0).abs() < 1e-5 && (p[2] - 3.0).abs() < 1e-5, "{p:?}");
        let i = a_inverse_times_b(&t, &t);
        assert!((i[0] - 1.0).abs() < 1e-6 && i[12].abs() < 1e-6, "{i:?}");
    }
}

/// The exe's own bytes for `FUN_008931E0` through its caller `0x90C140` (`tests/fn_vectors/0090c140.vec`, run by
/// `mercs2_probe fn-vectors`; the flip's `out + 0x10` is the callee's output, `in + 0x10` its input): [`inverse`] against
/// every word of the inverted transform.
#[cfg(test)]
mod fn_vectors_x87b {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn is_snan(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// The two narrow NaN allowances of BRIEF_LANE.md. The harness's emulator keeps a signalling NaN's bits through `fld
    /// m32` and a real x87 quiets it at the load (INFERRED): on a row with a signalling NaN input the top fraction bit of
    /// every NaN word is set on both sides. An invalid operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` on
    /// the arm64 machine the tests run on: exactly that pair compares equal.
    fn same(exe: u32, port: u32, snan_row: bool) -> bool {
        let quiet = |w: u32| if snan_row && w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 { w | 0x0040_0000 } else { w };
        let (exe, port) = (quiet(exe), quiet(port));
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// `0x8931E0` on all 639 rows of `0090c140.vec`: the 16 words of the inverse (`out + 0x10`), including the translation's
    /// NaN-tie rows 335 and 336 (words 12 to 14: the exe keeps the NaN with the sign bit clear).
    #[test]
    fn fn_008931e0_inverse_via_0090c140() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/0090c140.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0090c140"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), 639);
        let mut differing: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (inp, out) = (&c.inputs[0], &c.outputs[0]);
            let t: Transform = std::array::from_fn(|k| f32::from_bits(word(inp, 0x10 + 4 * k)));
            let snan = (0..16).any(|k| is_snan(word(inp, 0x10 + 4 * k)));
            let got = inverse(&t);
            for (k, g) in got.iter().enumerate() {
                let e = word(out, 0x10 + 4 * k);
                if !same(e, g.to_bits(), snan) {
                    differing.push(format!("case {} word {k}: exe {e:#010x}, port {:#010x}", c.index, g.to_bits()));
                }
            }
        }
        assert!(differing.is_empty(), "0x8931E0: the words that differ: {differing:?}");
    }
}
