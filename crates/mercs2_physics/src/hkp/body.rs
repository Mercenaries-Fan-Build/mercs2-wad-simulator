//! How pc-v10 turns a model's `PHY2` records into rigid bodies: `FUN_0041B0D0` (build the bodies of one
//! owner) and the mass step of `FUN_00430E90` (CreatePhysics), with everything they call.
//!
//! ```text
//! FUN_00430E90 CreatePhysics      matrix, layer record, quality, mass, extra shape
//!   FUN_0041B0D0                  quality promotion, FUN_0041AF50 system groups, FUN_0041B040 merge test
//!     FUN_0041A670                one call per enabled root (or one for the whole model when merged)
//!       FUN_0041A890              shape (FUN_00418000 | FUN_00417DD0 → FUN_00418200), filter
//!                                 FUN_0041ACD0 + the layer selector 0x247ECD0, cinfo FUN_00418320
//!         FUN_008D5570            hkpRigidBody(cinfo): FUN_008D4E90 motion, FUN_008D4D10, FUN_008D4C90
//!   0x431021–0x431066             link[0]'s body: setMass FUN_008D4BF0, FUN_00415EB0 inertia rescale
//! ```
//!
//! Sources: the notes repo's [`docs/reverse_engineer/havok_contact/body_construction.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/body_construction.md) and every function
//! named at its item, read again in the asm of `mercs2_unpacked.exe` (pc-v10). Arithmetic follows the code
//! it ports: x87 through [`super::x87`], SSE as plain `f32`.
//!
//! What the image does not hold, or this port does not cover, is an argument or a hard error:
//! - The attachment `0x41B670` a layer-19 body gets (`FUN_0041B9F0`) runs in the SecuROM VM
//!   (`[0x24596FC]` = `0x24F2C50` at run time): a hard error.
//! - The node matrices go through `d3dx9_36.dll`'s `D3DXQuaternionNormalize`, `D3DXMatrixRotationQuaternion`
//!   and `D3DXMatrixMultiply` (import thunks `0x96BC7C`, `0x96BC82`, `0x96BC94`). Their code is outside the
//!   image: [`d3dx_quaternion_normalize`] and [`d3dx_matrix_rotation_quaternion`] are the DLL paths of
//!   [`mercs2_core::d3dx`]; [`d3dx_matrix_multiply`] is the SSE body the captures run
//!   (`mercs2_core::d3dx`).
//! - A mass record's initial velocity is turned by `D3DXVec3TransformNormal` (`0x96BC76`, `0x41AB93`): a
//!   nonzero one is a hard error.
//! - Which layer record and quality each owner class passes, the node-enable bitset, the owner's merge
//!   flag (`+0x15`), its subsystem bits (vtable `+0x104`) and the two runtime globals the code reads
//!   (`0x117502A`, `0x2460574`) are the caller's ([`BuildArgs`]).
//! - The two-pass flag (`req+0x30`) is CreatePhysics' `[ebp+0x20]`, which the owner's build slot passes
//!   ([`BuildArgs::two_pass`]); the link's second shape it gives ([`BuiltBody::link_shape`]) has no ported
//!   reader.
//! - The update path (an owner that already has bodies: `FUN_0041A7D0` re-filtering, `FUN_004325C0`) is not
//!   ported: [`build_bodies`] builds an owner's first bodies.
//! - The post-build pass `FUN_0041A570` (the joint loop `0x68F940`, run when [`merges`] is false) is
//!   [`super::gate::PoweredGates::make_prop_joints`]: it needs the bodies in the world, so the caller runs it.

use mercs2_formats::havok::RawPackfile;
use mercs2_formats::phy2_wrapper::{mopp_object, parse_phy2_records, phy2_packfile, wp_array, MassRecord, Node, Phy2Records};

use super::entity::{Deactivator, Material, RigidBody, RESPONSE_SIMPLE_CONTACT};
use super::motion::{
    quat_to_matrix, Motion, MOTION_BOX_INERTIA, MOTION_CHARACTER, MOTION_FIXED, MOTION_KEYFRAMED, MOTION_SPHERE_INERTIA, MOTION_STABILIZED_BOX_INERTIA, MOTION_STABILIZED_SPHERE_INERTIA, MOTION_THIN_BOX_INERTIA,
};
use super::shape::{
    rotate, set_mul, Aabb, BoxShape, CapsuleShape, ChildShape, Convex, ConvexTransformShape, ConvexTranslateShape, ConvexVerticesShape, ListChild, ListShape, MoppBvTreeShape, RootShape, SphereShape, Transform, Vec4,
};
use super::ufloat8;
use super::x87::{ld, st};

/// A D3DX matrix: sixteen floats row by row, row 3 the translation.
pub type Matrix = [f32; 16];

/// The identity matrix (the `I4` `FUN_0041A890` builds at `0x41A89C`–`0x41A926`).
pub use mercs2_core::d3dx::IDENTITY as IDENTITY_MATRIX;

/// The cinfo's motion type (`+0xB0`) of a body that moves, 1 (`lea eax, [4*eax + 1]` with the stabilized
/// flag clear, `0x418573`): `FUN_008D4E90` turns it into a sphere or a box motion.
const CINFO_MOTION_DYNAMIC: u8 = 1;

/// `f32 [0xB9B664]` = 1.0.
const ONE: f32 = 1.0;
/// `f32 [0xB9C548]` = 1/15: the row-ratio floor of `FUN_00415B00`.
const INERTIA_RATIO_FLOOR: u32 = 0x3D88_8889;
/// `f32 [0xBEAEB8]` = 16/15: the factor `FUN_00415B00` applies to every row.
const INERTIA_FACTOR: u32 = 0x3F88_8889;
/// `f32 [0xB9852C]` = 0.8: the floor of the angular damping (`0x41841D`).
const ANGULAR_DAMPING_FLOOR: u32 = 0x3F4C_CCCD;
/// `f32 [0xBEB4C8]` = 132.0: the cinfo's maxLinearVelocity (`0x4184F1`).
const MAX_LINEAR_VELOCITY: u32 = 0x4304_0000;
/// `f32 [0xBEAC24]` = 3π: the cinfo's maxAngularVelocity (`0x418502`).
const MAX_ANGULAR_VELOCITY: u32 = 0x4116_CBE4;
/// `f32 [0xBEA9AC]` = `FLT_MAX`: a mass record whose `+0x04` is this asks for the shape's inertia
/// (`0x418565`).
const COMPUTE_INERTIA: u32 = 0x7F7F_FFFF;
/// `f32 [0xBEAB40]` = `0x7F7FFFEE`: a fixed body's allowedPenetrationDepth when the cinfo's is not above 0
/// (`0x8D5619`).
const FIXED_PENETRATION_DEPTH: u32 = 0x7F7F_FFEE;
/// `double [0xB58B88]` = `0x3FE99999A0000000`, f32 0.8 widened: the sphere test's fraction of the largest
/// diagonal (`0x8D4FBE`).
const SPHERE_FRACTION: f64 = 0.8f32 as f64;
/// `f32 [0xB1499C]` = 0.5: the extent under which the penetration depth scales (`0x8D4CD8`).
const PENETRATION_EXTENT: f32 = 0.5;
/// `double [0xB58B80]` = 0.2 (`0x8D4CEC`).
const PENETRATION_SCALE: f64 = 0.2;
/// `f32 [0xB11FD8]` = 0.1 (`0x8D4CFB`).
const PENETRATION_DEPTH: u32 = 0x3DCC_CCCD;
/// `double [0xBEA940]` = 0.5 (`0x8D4DAE`, `0x8C87B8`).
const HALF: f64 = 0.5;
use super::shape::{LIST_AABB_START_MAX, LIST_AABB_START_MIN};
/// The layer `FUN_0041ACD0` gives a child whose node is disabled (`0x41ADD5`, `0x41AE5C`).
pub const DISABLED_LAYER: u32 = 24;
/// The layer `FUN_0041B9F0` tests for the attachment `0x41B670` adds (`0x41B9F6`, `0x41BA4D`).
pub const ATTACHMENT_LAYER: u32 = 19;
/// The layer records `FUN_00417A10(index)` (ECX = index, EAX = the record) writes, by index, each slot
/// REQ `+0x00`..`+0x1C` in order, −1 as `None`. Its jump table `0x417B08` sends index 0 through the
/// SecuROM gadget `0x589436` (`[0x245AF50]` rotated left by the low byte of `[0x4945CB]`: `0x8020BD0B`
/// rol 1) to `0x417A17`, index 1 through `0x5889F7` (`[0x245AF48]` + `[0x67E320]` + 1) to `0x417A3E`,
/// index 2 through `0x5889E6` (`[0x6F1C11]` ^ `[0x245AF44]`) to `0x417A76`, index 3 through `0x588A09`
/// (`[0x245AF4C]` + `[0x441831]`) to `0x417A9D`, and index 4 to `0x417AD5` directly; the operands are the
/// same in the image and in the mid-mission and flying-winch captures. The build slots that pass them:
/// the dynamic prop's `0x43CCD0` (1, and 2 with the owner's `+0x132`), the static owner's `0x435E30`
/// (3), the boat's `0x435530` (4).
pub const OWNER_LAYER_RECORDS: [[Option<i32>; 8]; 5] = [
    [Some(8), Some(9), Some(8), Some(9), Some(8), Some(9), Some(11), Some(11)],
    [Some(14), Some(17), Some(13), Some(16), Some(12), Some(15), Some(19), None],
    [Some(14), Some(17), Some(18), None, None, None, None, None],
    [Some(4), Some(7), Some(3), Some(6), Some(2), Some(5), Some(19), None],
    [Some(29), Some(29), Some(8), Some(9), Some(28), Some(28), Some(11), Some(11)],
];

/// The system-group counter wraps here (`0x41AFF5`).
const GROUP_COUNTER_WRAP: u16 = 0xFFFF;
/// The number of system-group slots (`0x41AFDC`).
pub const GROUP_SLOTS: usize = 17;

/// `hkpShapeType` values (`FUN_008BFB60`) of the shapes construction meets.
pub use super::shape::{SHAPE_BOX, SHAPE_CAPSULE, SHAPE_CONVEX_TRANSFORM, SHAPE_CONVEX_TRANSLATE, SHAPE_CONVEX_VERTICES, SHAPE_LIST, SHAPE_MOPP, SHAPE_SPHERE, SHAPE_TRANSFORM};

/// The collision dispatcher's alternate-type table, one word per shape type: bit k set means the type is
/// also type k. `[[[0x117504C]+0x23C]+0x74]+0x110` = `0x2021DA40` in both captures (`20261103_new-game-
/// first-mission-start`, `20261021_chris-jacobs-flying-winch`), the same 32 words; Havok builds it at
/// start-up, so it is read from the captures, not the image. Construction tests bit 1 (convex,
/// `0x417D05`), bit 9 (bv-tree, `0x41827F`) and bit 10 (list, `0x41AD0B`).
pub const ALTERNATE_TYPES: [u32; 32] = [
    0x00000001, 0x02000002, 0x02000006, 0x0200000A, 0x02000012, 0x02000022, 0x02000042, 0x02000082, 0x00000100, 0x00000200, 0x00000500, 0x00000A00, 0x02001002, 0x02002002, 0x01004000, 0x00008100,
    0x00010000, 0x00020000, 0x00040000, 0x02080002, 0x00100000, 0x00200000, 0x00400100, 0x00800000, 0x01000000, 0x02000000, 0x04000000, 0x09000000, 0x10000000, 0x20000000, 0x40000000, 0x80000000,
];

/// Whether `x` is above 0: false for NaN, as every `comiss`/`fcomp` test of the code is.
fn above_zero(x: f32) -> bool {
    x.partial_cmp(&0.0) == Some(std::cmp::Ordering::Greater)
}

/// Whether shape type `t` has alternate type `bit`.
pub fn has_alternate_type(t: u8, bit: u32) -> bool {
    ALTERNATE_TYPES[usize::from(t)] >> bit & 1 == 1
}

// ───────────────────────────── matrices ─────────────────────────────

/// `D3DXMatrixMultiply(out, a, b)` (import `0x96BC94`).
pub use mercs2_core::d3dx::matrix_multiply as d3dx_matrix_multiply;
pub use mercs2_core::d3dx::vec3_transform_coord as d3dx_vec3_transform_coord;
pub use mercs2_core::d3dx::vec3_transform_normal as d3dx_vec3_transform_normal;
pub use mercs2_core::d3dx::RCPPS_ONE_CAPTURE_CPU;

/// `D3DXQuaternionNormalize` (import `0x96BC7C`), in [`mercs2_core::d3dx`].
pub use mercs2_core::d3dx::quaternion_normalize as d3dx_quaternion_normalize;

/// `D3DXMatrixRotationQuaternion` (import `0x96BC82`) as a full matrix: rows 0–2 the rotation of
/// [`mercs2_core::d3dx::matrix_rotation_quaternion`] with column 3 zero, row 3 (0, 0, 0, 1).
pub fn d3dx_matrix_rotation_quaternion(q: [f32; 4]) -> Matrix {
    let r = mercs2_core::d3dx::matrix_rotation_quaternion(q);
    [r[0][0], r[0][1], r[0][2], 0.0, r[1][0], r[1][1], r[1][2], 0.0, r[2][0], r[2][1], r[2][2], 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// A node's local matrix as `FUN_0041BE30` builds it (and `FUN_004177E0`, `FUN_00417DD0`, `FUN_00418320`
/// inline): the rotation of the normalized quaternion (`+0x10`), row 3 = (translation `+0x04`, 1.0).
pub fn node_local_matrix(node: &Node) -> Matrix {
    let mut m = d3dx_matrix_rotation_quaternion(d3dx_quaternion_normalize(node.rotation));
    m[12..15].copy_from_slice(&node.translation);
    m[15] = ONE;
    m
}

/// `FUN_004177E0` (entry `0x4177E0` → stolen `sub esp, 0xDC` at `0x4F1418` → `0x4177EC`): a node's world
/// matrix, L(node)·L(parent)·… up the `+0x34` chain (`0x417854`–`0x4179F2`); the identity for no node
/// (`0x4177F3`–`0x41784D`).
pub fn node_world_matrix(nodes: &[Node], node: Option<usize>) -> Matrix {
    let Some(n) = node else { return IDENTITY_MATRIX };
    let mut w = node_local_matrix(&nodes[n]);
    let mut p = nodes[n].parent;
    while let Some(i) = p {
        w = d3dx_matrix_multiply(&w, &node_local_matrix(&nodes[i]));
        p = nodes[i].parent;
    }
    w
}

/// `FUN_008231D0`: the quaternion of a matrix's rotation, in [`mercs2_core::d3dx`] with the routines
/// it shares with the hibernation grid and the audio listener.
pub use mercs2_core::d3dx::matrix_to_quaternion;

/// `FUN_00407730` (EAX = matrix, EDI = out): the `hkTransform` of a matrix: the rotation of its quaternion
/// (`FUN_008231D0`, then `0x88D070`), the translation its row 3 with w = 0.
pub fn matrix_to_transform(m: &Matrix) -> Transform {
    let r = quat_to_matrix(matrix_to_quaternion(m));
    let mut t = [0.0f32; 16];
    for c in 0..3 {
        t[4 * c..4 * c + 4].copy_from_slice(&r[c]);
    }
    t[12..15].copy_from_slice(&m[12..15]);
    t
}

/// The identity `hkTransform` at `0xBF65A0` (translation w = 1.0).
pub const IDENTITY_TRANSFORM: Transform = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

// ───────────────────────────── shapes ─────────────────────────────

/// A shape as construction builds it.
#[derive(Clone, Debug, PartialEq)]
pub enum BodyShape {
    /// A convex shape: `hkpConvexVerticesShape` (7), `hkpBoxShape` (5), `hkpSphereShape` (2) or
    /// `hkpCapsuleShape` (6) from the packfile, or the `hkpConvexTranslateShape` (12) /
    /// `hkpConvexTransformShape` (13) `FUN_00417C60` wraps one in.
    Convex(Convex),
    /// `hkpMoppBvTreeShape` (type 11) over a `WpMeshShape16` from the packfile.
    Mopp(MoppBvTreeShape),
    /// `hkpTransformShape` (type 28, vtable `0xB58604`, ctor `0x8CD080`): child `+0x14`, transform
    /// `+0x30` (its quaternion `+0x20` is not kept: getAabb does not read it).
    Transform { child: Box<BodyShape>, transform: Transform },
    /// The game's list shape (vtable `0xBA8C44`, built by `FUN_00418200`).
    List(BodyList),
}

/// Why a `hkpTransformShape` does not reach the narrowphase.
const TRANSFORM_SHAPE_NOT_PORTED: &str = "a hkpTransformShape (type 28): FUN_00417C60 builds one around a non-convex shape, which only the merged-model path FUN_00417DD0 (owner+0x15 set) places under a non-identity node; the agent2 transform agents #25/#26 that collide it are not ported";

/// The game's list shape: `hkpListShape` (ctor `0x8CB4E0`) with the game's vtables `0xBA8C44` /
/// `0xBA8C6C` and `+0x70` = 0.
#[derive(Clone, Debug, PartialEq)]
pub struct BodyList {
    /// `+0x18` childInfo.
    pub children: Vec<BodyListChild>,
    /// `+0x30` aabbHalfExtents and `+0x40` aabbCenter, set by recalcAabbExtents `0x8C8630`.
    pub aabb_half_extents: Vec4,
    pub aabb_center: Vec4,
    /// `+0x50` enabledChildren: all ones (`0x8CB54E`).
    pub enabled_children: [u32; 8],
}

/// One `hkpListShape::ChildInfo` with the node its shape's userData names.
#[derive(Clone, Debug, PartialEq)]
pub struct BodyListChild {
    pub shape: BodyShape,
    /// The node record the shape's userData (`+0x08`) points at; `None` for the extra shape.
    pub node: Option<usize>,
    /// That node's shape record's [`materials`](mercs2_formats::phy2_wrapper::ShapeRecord::materials).
    pub materials: Vec<u32>,
    /// `+0x04` collisionFilterInfo, written by `FUN_0041ACD0` through `0x8C8860`.
    pub collision_filter_info: u32,
}

impl BodyShape {
    /// `+0x0C` the shape type.
    pub fn shape_type(&self) -> u8 {
        match self {
            BodyShape::Convex(c) => c.shape_type(),
            BodyShape::Mopp(_) => SHAPE_MOPP,
            BodyShape::Transform { .. } => SHAPE_TRANSFORM,
            BodyShape::List(_) => SHAPE_LIST,
        }
    }

    /// The shape's getAabb (vtable `+0x1C`) under `t` with `tolerance`. A transform shape's is
    /// `0x8CD0D0`: the child's getAabb under [`set_mul`](t, `+0x30`).
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Result<Aabb, String> {
        match self {
            BodyShape::Convex(c) => Ok(c.get_aabb(t, tolerance)),
            BodyShape::Mopp(s) => Ok(s.get_aabb(t, tolerance)),
            BodyShape::Transform { child, transform } => child.get_aabb(&set_mul(t, transform), tolerance),
            BodyShape::List(l) => l.get_aabb(t, tolerance),
        }
    }

    /// The shape as a body's collidable root for the narrowphase: a list (its children convex or MOPP)
    /// or a convex shape. A bare MOPP is never a root (`FUN_00418200` makes a bv-tree shape, alternate
    /// type 9, a list); a transform shape is not covered.
    pub fn to_root_shape(&self) -> Result<RootShape, String> {
        match self {
            BodyShape::List(l) => Ok(RootShape::List(l.to_list_shape()?)),
            BodyShape::Convex(c) => Ok(RootShape::Convex(c.clone())),
            BodyShape::Mopp(_) => Err("a bare hkpMoppBvTreeShape as a body's root: FUN_00418200 makes a bv-tree shape (alternate type 9) a list, so construction does not build one".into()),
            BodyShape::Transform { .. } => Err(format!("the body's root is {TRANSFORM_SHAPE_NOT_PORTED}")),
        }
    }
}

impl BodyList {
    /// `0x8CB4E0` (via `FUN_00418200` `0x4182B6`): the list over `children` (filter infos 0 until
    /// `FUN_0041ACD0` writes them), its extents from recalcAabbExtents `0x8C8630` and every child enabled.
    fn new(children: Vec<(BodyShape, Option<usize>)>) -> Result<BodyList, String> {
        let children: Vec<BodyListChild> = children.into_iter().map(|(shape, node)| BodyListChild { shape, node, materials: Vec::new(), collision_filter_info: 0 }).collect();
        let (aabb_half_extents, aabb_center) = recalc_aabb_extents(&children)?;
        Ok(BodyList { children, aabb_half_extents, aabb_center, enabled_children: [u32::MAX; 8] })
    }

    /// getAabb `0x8C8B20`. A list whose four half-extent lanes are all !(0 < he) recomputes them first
    /// (`0x8C8B2E`–`0x8C8BA7`); no list construction builds has that. Then min starts at f32 `0x7EFFFFEE`
    /// on four lanes and max at (`0xFEFFFFEE`, −min.y, −min.z, −min.w); per child (key order) its getAabb
    /// under `t` with `tolerance`, min = (new > min) ? min : new (`test ah, 0x41`), max = (new < max) ? max :
    /// new (`test ah, 5; jp`), lane by lane over four lanes.
    pub fn get_aabb(&self, t: &Transform, tolerance: f32) -> Result<Aabb, String> {
        if self.aabb_half_extents.iter().all(|&h| !above_zero(h)) {
            return Err("list getAabb 0x8C8B20 on a list whose half extents are not set (recalcAabbExtents 0x8C8630 from getAabb)".into());
        }
        let a = f32::from_bits(LIST_AABB_START_MIN);
        let mut out = Aabb { min: [a; 4], max: [f32::from_bits(LIST_AABB_START_MAX), -a, -a, -a] };
        for c in &self.children {
            let n = c.shape.get_aabb(t, tolerance)?;
            for k in 0..4 {
                out.min[k] = if n.min[k] > out.min[k] { out.min[k] } else { n.min[k] };
                out.max[k] = if n.max[k] < out.max[k] { out.max[k] } else { n.max[k] };
            }
        }
        Ok(out)
    }

    /// The list as the narrowphase takes it: every child a convex shape or a MOPP.
    pub fn to_list_shape(&self) -> Result<ListShape, String> {
        let children = self
            .children
            .iter()
            .enumerate()
            .map(|(k, c)| {
                let shape = match &c.shape {
                    BodyShape::Convex(s) => ChildShape::Convex(s.clone()),
                    BodyShape::Mopp(m) => ChildShape::Mopp(m.clone()),
                    BodyShape::Transform { .. } => return Err(format!("list child {k} is {TRANSFORM_SHAPE_NOT_PORTED}")),
                    BodyShape::List(_) => return Err(format!("list child {k}: a list shape (type {SHAPE_LIST}) as a list child is not covered")),
                };
                Ok(ListChild { shape, collision_filter_info: c.collision_filter_info })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(ListShape { children, enabled_children: self.enabled_children, materials: self.children.iter().map(|c| c.materials.clone()).collect() })
    }
}

/// recalcAabbExtents `0x8C8630` (x87): child 0's getAabb(identity `0xBF65A0`, 0) is the start; for each
/// further child min = (new > min) ? min : new (`test ah, 0x41`) and max = (new < max) ? max : new
/// (`test ah, 5; jnp`) over four lanes; then halfExtents = f32(f32(max − min)·0.5) and
/// center = f32(f32(max + min)·0.5), four lanes each.
fn recalc_aabb_extents(children: &[BodyListChild]) -> Result<(Vec4, Vec4), String> {
    let first = children.first().ok_or("recalcAabbExtents of a list without children")?;
    let mut a = first.shape.get_aabb(&IDENTITY_TRANSFORM, 0.0)?;
    for c in &children[1..] {
        let n = c.shape.get_aabb(&IDENTITY_TRANSFORM, 0.0)?;
        for k in 0..4 {
            a.min[k] = if n.min[k] > a.min[k] { a.min[k] } else { n.min[k] };
            a.max[k] = if n.max[k] < a.max[k] { a.max[k] } else { n.max[k] };
        }
    }
    let he = [0, 1, 2, 3].map(|k| st(ld(st(ld(a.max[k]) - ld(a.min[k]))) * HALF));
    let c = [0, 1, 2, 3].map(|k| st(ld(st(ld(a.max[k]) + ld(a.min[k]))) * HALF));
    Ok((he, c))
}

/// `FUN_00417C60` (ECX = matrix, ESI = shape): the shape placed by the matrix. It is the shape itself when
/// m00 = m11 = m22 = 1.0 and the translation row is 0 (`ucomiss`, so −0 counts as 0 and NaN as different;
/// the rotation's other entries are not tested). Otherwise the matrix's `hkTransform` (`FUN_00407730`) and,
/// for a convex shape (alternate type 1), an `hkpConvexTransformShape` (ctor `0x8CC480`) when a diagonal
/// entry is not 1, else an `hkpConvexTranslateShape` (ctor `0x8CBAF0`) of the transform's translation; for
/// any other shape an `hkpTransformShape`.
fn place(m: &Matrix, shape: BodyShape) -> BodyShape {
    let rotated = m[0] != ONE || m[5] != ONE || m[10] != ONE;
    let translated = m[12] != 0.0 || m[13] != 0.0 || m[14] != 0.0;
    if !rotated && !translated {
        return shape;
    }
    let t = matrix_to_transform(m);
    let shape_type = shape.shape_type();
    if has_alternate_type(shape_type, 1) {
        let BodyShape::Convex(c) = shape else { panic!("FUN_00417C60: shape type {shape_type} has alternate type 1 (convex) but is not one of the convex shapes construction builds") };
        let wrapped = if rotated { Convex::Transform(Box::new(ConvexTransformShape::new(c, t))) } else { Convex::Translate(Box::new(ConvexTranslateShape::new(c, [t[12], t[13], t[14], 0.0]))) };
        BodyShape::Convex(wrapped)
    } else {
        BodyShape::Transform { child: Box::new(shape), transform: t }
    }
}

// ───────────────────────────── the model ─────────────────────────────

/// The per-model physics object construction reads (`FUN_0041A890`'s first argument): the `PHY2` records and
/// the shapes of the packfile's `WpArray`, by index.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelPhysics {
    pub records: Phy2Records,
    /// The `WpArray` elements in index order.
    pub shapes: Vec<BodyShape>,
}

impl ModelPhysics {
    /// The model of a `PHY2` chunk body.
    pub fn from_phy2(body: &[u8]) -> Result<ModelPhysics, String> {
        let records = parse_phy2_records(body)?;
        let (pk, raw) = phy2_packfile(body)?;
        let shapes = wp_array(pk, &raw)?.into_iter().map(|e| packfile_shape(pk, &raw, e.src, &e.class)).collect::<Result<Vec<_>, String>>()?;
        Ok(ModelPhysics { records, shapes })
    }

    /// The shape the shape record of node `n` names, with the record's pass flags.
    fn node_shape(&self, n: usize) -> Result<Option<(BodyShape, u32)>, String> {
        let Some(s) = self.records.nodes[n].shape else { return Ok(None) };
        let rec = &self.records.shapes[s];
        let i = rec.shape_index() as usize;
        let shape = self.shapes.get(i).ok_or_else(|| format!("node {n}: shape index {i} past the {}-element WpArray", self.shapes.len()))?;
        Ok(Some((shape.clone(), rec.pass_flags())))
    }

    fn mass(&self, n: usize) -> Option<&MassRecord> {
        self.records.nodes[n].mass.map(|m| &self.records.masses[m])
    }

    /// `FUN_0041B1E0(model, out, bitset)` (SSE): the box of the model's shapes, (min x, y, z, max x, y, z).
    /// For each root ([`Phy2Records::roots`]) whose bit is set (`0x41B246`–`0x41B25F`), the box of its tree
    /// (`FUN_0041B490`, [`Self::tree_box`]) from (`FLT_MAX` ×3, −`FLT_MAX` ×3) (`[0xBEA9AC]`, `[0xBEAA50]`);
    /// a box whose min x is still `FLT_MAX` is skipped (`ucomiss`, `0x41B33D`); a box inside the running one
    /// on all six lanes is skipped (`comiss`/`jb`, `jae`, `0x41B34E`–`0x41B39A`; a NaN lane merges); else
    /// each min lane is the running one when the box's is above it and each max lane the running one when
    /// it is above the box's (`0x41B39C`–`0x41B411`). Six zeros for no root, or when the running min x is
    /// still `FLT_MAX` at the end (`0x41B42E`–`0x41B456`).
    ///
    /// The parent matrix the function forms for a root with a parent (`FUN_004177E0`, `0x41B2C5`) and the
    /// world matrix `FUN_0041B490` passes down are never read by the boxes, so they are not formed here.
    pub fn shape_box(&self, enable: &EnableBits) -> Result<[f32; 6], String> {
        let (big, small) = (f32::from_bits(COMPUTE_INERTIA), -f32::from_bits(COMPUTE_INERTIA));
        let mut acc = [big, big, big, small, small, small];
        let roots = self.records.roots();
        for &r in &roots {
            if !enable.test(&self.records.nodes, r)? {
                continue;
            }
            let mut b = [big, big, big, small, small, small];
            self.tree_box(r, enable, &mut b)?;
            if b[0] == big {
                continue;
            }
            let inside = b[0] >= acc[0] && b[1] >= acc[1] && b[2] >= acc[2] && acc[3] >= b[3] && acc[4] >= b[4] && acc[5] >= b[5];
            if inside {
                continue;
            }
            for k in 0..3 {
                acc[k] = if b[k] > acc[k] { acc[k] } else { b[k] };
                acc[3 + k] = if acc[3 + k] > b[3 + k] { acc[3 + k] } else { b[3 + k] };
            }
        }
        if roots.is_empty() || acc[0] == big {
            return Ok([0.0; 6]);
        }
        Ok(acc)
    }

    /// `FUN_0041B490(node, box, parent, bitset)` (SSE): when the node has a shape record, its bit is set and
    /// the record's shape (`+0x64`) is not null, the box grows by the shape's getAabb (vtable `+0x1C`,
    /// tolerance 0) in the `hkTransform` (`FUN_00407730`) of the node's **local** matrix ([`node_local_matrix`];
    /// `lea eax, [esp+0x50]` at `0x41B57A` is the local matrix, not the product `0x96BC94` writes at
    /// `[esp+0xD0]`): each max lane takes the shape's when it is above (`comiss`/`jbe`), each min lane takes
    /// the shape's when the box's is above it (`0x41B59E`–`0x41B631`). Then each child in turn (first child
    /// `+0x38`, next sibling `+0x3C`), whatever the node's bit (`0x41B636`–`0x41B658`).
    fn tree_box(&self, n: usize, enable: &EnableBits, b: &mut [f32; 6]) -> Result<(), String> {
        let node = &self.records.nodes[n];
        if node.shape.is_some() && enable.test(&self.records.nodes, n)? {
            let (shape, _) = self.node_shape(n)?.expect("a node with a shape record");
            let a = shape.get_aabb(&matrix_to_transform(&node_local_matrix(node)), 0.0).map_err(|e| format!("node {n}: {e}"))?;
            for k in 0..3 {
                b[3 + k] = if a.max[k] > b[3 + k] { a.max[k] } else { b[3 + k] };
                b[k] = if b[k] > a.min[k] { a.min[k] } else { b[k] };
            }
        }
        let mut c = node.first_child;
        while let Some(i) = c {
            self.tree_box(i, enable, b)?;
            c = self.records.nodes[i].next_sibling;
        }
        Ok(())
    }
}

fn packfile_shape(pk: &[u8], raw: &RawPackfile, src: usize, class: &str) -> Result<BodyShape, String> {
    Ok(match class {
        "hkpConvexVerticesShape" => BodyShape::Convex(Convex::Vertices(ConvexVerticesShape::from_packfile(pk, raw, src)?)),
        "hkpMoppBvTreeShape" => {
            let m = mopp_object(pk, raw, src)?;
            BodyShape::Mopp(MoppBvTreeShape { code: m.code, info: m.info, mesh: m.mesh })
        }
        "hkpBoxShape" => BodyShape::Convex(Convex::Box(BoxShape::from_packfile(pk, raw, src)?)),
        "hkpSphereShape" => BodyShape::Convex(Convex::Sphere(SphereShape::from_packfile(pk, raw, src)?)),
        "hkpCapsuleShape" => BodyShape::Convex(Convex::Capsule(CapsuleShape::from_packfile(pk, raw, src)?)),
        other => return Err(format!("WpArray element of class {other}: no shape type for it")),
    })
}

// ───────────────────────────── the arguments ─────────────────────────────

/// The owner's node-enable bitset (CreatePhysics copies it from `[[owner+0xB0]+0x30]`, `+0x14` the words):
/// bit K of word K >> 5 enables the node of HIER index K (mask table `0xB92A88` = 1 << k).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnableBits {
    pub words: Vec<u32>,
}

impl EnableBits {
    /// Whether node `n`'s HIER index is enabled (`sar eax, 5; test [4*ecx + 0xB92A88]`).
    pub fn test(&self, nodes: &[Node], n: usize) -> Result<bool, String> {
        let k = nodes[n].hier_index;
        let w = self.words.get((k >> 5) as usize).filter(|_| k >= 0).ok_or_else(|| format!("node {n}: HIER index {k} outside the {}-word enable bitset", self.words.len()))?;
        Ok(w & (1 << (k & 31)) != 0)
    }
}

/// Where the instance's system groups come from (`FUN_0041AF50`).
pub enum SystemGroups<'a> {
    /// The owner already holds its 17 slots (`owner+0x16` nonzero): they are copied.
    Owner([u16; GROUP_SLOTS]),
    /// The owner holds none: each slot in use takes the next value of the counter at
    /// `[[0x117504C]+0x39C]` ([`next_system_group`]), which the caller owns.
    Allocate { counter: &'a mut u16 },
}

/// The next value of the system-group counter `[[0x117504C]+0x39C]`: one more, and 1 when that is
/// 0xFFFF. Body construction draws it so (`0x41AFF5`), and so does `HumanPhysics::Activate`, twice per
/// actor (`0x425C82`..`0x425CC5`: `add word [eax+0x39C], 1`; `cmp cx, 0xFFFF; jb`; `mov word [eax+0x39C], 1`).
pub fn next_system_group(counter: &mut u16) -> u16 {
    *counter = counter.wrapping_add(1);
    if *counter == GROUP_COUNTER_WRAP {
        *counter = 1;
    }
    *counter
}

/// CreatePhysics' and the owner's inputs to `FUN_0041B0D0`.
#[derive(Clone, Debug, PartialEq)]
pub struct BuildArgs {
    /// The matrix `FUN_0041A670` receives (CreatePhysics forms it as `FUN_004017A0(M0)`·entity matrix
    /// with `D3DXMatrixMultiply`, `FUN_004017A0` the rigid inverse and M0 the owner's pose record at its
    /// root node index, `FUN_0068FBC0`).
    pub matrix: Matrix,
    /// The 8-dword layer record (CreatePhysics `[ebp+0xC]`, copied to REQ `+0x00`..`+0x1F`). A slot
    /// that is `None` is one the caller does not know; the layer selector reading it is an error that
    /// names the slot.
    pub layer_record: [Option<i32>; 8],
    /// CreatePhysics `[ebp+0x10]`.
    pub quality: i32,
    /// CreatePhysics `[ebp+0x1C]`, appended to the first body's shape.
    pub extra_shape: Option<BodyShape>,
    /// The owner's vtable `+0x104` value (`0x41A69A`).
    pub subsystem_bits: u32,
    /// `owner+0x15`, the first condition of the merge test `FUN_0041B040`.
    pub owner_merges: bool,
    /// The node-enable bitset.
    pub enable: EnableBits,
    /// The byte at `0x117502A` (0 in both captures): when set, quality 3 or 4 becomes 4 (the stolen
    /// `cmp byte [0x117502A], 0` of `0x41B0D3`, at `0x51625C`).
    pub quality_promotion: bool,
    /// The dword at `0x2460574` (30 in both captures, 0 in the image file): the layer the selector gives
    /// flags `0x40` on a non-mesh shape (`0x247ED4D`).
    pub layer_global: i32,
    /// REQ `+0x2C`, `FUN_0041B0D0`'s third stack argument (stored at `0x41B1A4`): nonzero gives a body
    /// of mass above 0 the cinfo motion type 5 instead of 1 (`0x41AAFA`, `0x418556`–`0x41857E`).
    /// CreatePhysics passes the literal 0 (`push 0` at `0x430FE1`).
    pub stabilized: bool,
    /// REQ `+0x30`, the two-pass flag: `FUN_0041B0D0`'s eighth stack argument (`0x41B155`, stored at
    /// `0x41B180`), which CreatePhysics forwards from its `[ebp+0x20]` (`0x430FBF`). Set, the body's
    /// shape is built from the shape records of pass 1 and those of pass 0 make the link's second shape
    /// (`0x41A967`–`0x41A9D4`); when pass 1 gives no shape the body takes pass 0's (`0x41A9D6`). The
    /// owner's build slot chooses it ([`BuiltBody::link_shape`]).
    pub two_pass: bool,
}

// ───────────────────────────── the body ─────────────────────────────

/// One body construction built.
pub struct BuiltBody {
    /// The node whose mass record and transform the cinfo took.
    pub node: usize,
    /// `+0x10` collidable.shape.
    pub shape: Option<BodyShape>,
    /// `+0x2C` collisionFilterInfo.
    pub collision_filter_info: u32,
    /// `+0x2A` objectQualityType.
    pub quality_type: u16,
    /// `+0x58` allowedPenetrationDepth.
    pub allowed_penetration_depth: f32,
    /// The entity: its motion (`+0xD0`, type 4 box, 2 sphere, 5 stabilized box or 7 fixed), material, uid
    /// (`0xFFFFFFFF` from the entity ctor `0x8DDBF4`), process-contact delay and deactivator state.
    pub body: RigidBody,
    /// The link's second shape (`link + 0x3C`, stored at `0x41AB26`): with [`BuildArgs::two_pass`] set
    /// and a body shape from pass 1, the shape `FUN_00418000` builds from the pass-0 records with no
    /// extra shape (`0x41A9A0`–`0x41A9D0`), its filter infos written by the body's filter `FUN_0041ACD0`
    /// (`0x41AA8D`, its answer unused); `None` otherwise. **No reader of
    /// `link + 0x3C` is ported**: nothing in the port uses it.
    pub link_shape: Option<BodyShape>,
}

/// One body of a built instance: the node it was built for (the link's `+0x4C`) and its handle in the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstanceBody {
    pub node: usize,
    pub body: usize,
}

/// `FUN_00409DE0` (EDX = the instance's links, EDI = the node): the handle of the first body built for `node`,
/// `None` when the instance has none.
pub fn instance_body(links: &[InstanceBody], node: usize) -> Option<usize> {
    links.iter().find(|l| l.node == node).map(|l| l.body)
}

/// A constructed body as the Havok world takes it (`HavokWorld::create_entity`): the entity, and its
/// collidable's shape in the narrowphase's form, filter info and quality type.
pub struct WorldBody {
    pub body: RigidBody,
    pub shape: RootShape,
    pub collision_filter_info: u32,
    pub quality_type: u16,
}

impl BuiltBody {
    /// The entity for the island: its motion must be a sphere, box or fixed one, the types whose cases
    /// the island's accumulator build and integrators hold (`super::integrate`).
    pub fn into_rigid_body(self) -> Result<RigidBody, String> {
        match self.body.motion.motion_type {
            MOTION_SPHERE_INERTIA | MOTION_BOX_INERTIA | MOTION_FIXED => Ok(self.body),
            t => Err(format!("motion type {t}: the island covers sphere (2), box (4) and fixed (7) motions")),
        }
    }

    /// The body for the world ([`WorldBody`]): its entity ([`Self::into_rigid_body`]) and its shape as
    /// a collidable root ([`BodyShape::to_root_shape`]: a list or a bare convex shape). `None` for a
    /// body without a shape, which has no collidable.
    pub fn into_world_body(self) -> Result<Option<WorldBody>, String> {
        let Some(shape) = &self.shape else { return Ok(None) };
        let shape = shape.to_root_shape().map_err(|e| format!("node {}: {e}", self.node))?;
        let (collision_filter_info, quality_type) = (self.collision_filter_info, self.quality_type);
        Ok(Some(WorldBody { body: self.into_rigid_body()?, shape, collision_filter_info, quality_type }))
    }

    /// hkpRigidBody::setCenterOfMassLocal `0x8D5290`: the motion's slot 11 (`0x8DF3C0` → `0x896A40`), then
    /// `FUN_008D4D10` on the shape (objectRadius; the penetration depth is not recomputed).
    pub fn set_center_of_mass_local(&mut self, com: Vec4) -> Result<(), String> {
        set_center_of_mass(&mut self.body.motion, self.shape.as_ref(), com)
    }
}

/// hkpRigidBody::setCenterOfMassLocal `0x8D5290` on the motion of a body of `shape`.
pub fn set_center_of_mass(motion: &mut Motion, shape: Option<&BodyShape>, com: Vec4) -> Result<(), String> {
    set_center_of_mass_in_local(motion, com);
    if let Some(s) = shape {
        motion.object_radius = extents_and_radius(s, motion)?.1;
    }
    Ok(())
}

/// `0x896A40(com, motionState)`: d = f32(com − comLocal) on four lanes, comLocal = com, r = d turned by the
/// motion's rotation (`0x88EB30`), com0.xyz = f32(com0 + r) and com1.xyz = f32(r + com1).
fn set_center_of_mass_in_local(m: &mut Motion, com: Vec4) {
    let d = [0, 1, 2, 3].map(|k| st(ld(com[k]) - ld(m.com_local[k])));
    m.com_local = com;
    let mut t = [0.0f32; 16];
    for c in 0..3 {
        t[4 * c..4 * c + 4].copy_from_slice(&m.rotation[c]);
    }
    let r = rotate(&t, &[d[0], d[1], d[2]]);
    for ((c0, c1), r) in m.com0.iter_mut().zip(m.com1.iter_mut()).zip(r) {
        *c0 = st(ld(*c0) + ld(r));
        *c1 = st(ld(r) + ld(*c1));
    }
}

/// `FUN_008D4D10(shape, out)` (x87): the shape's getAabb(identity `0xBF65A0`, 0); ext = f32(max − min) on
/// four lanes; c = f32(f32(max + min)·0.5) per axis; d = f32(c − comLocal); objectRadius =
/// f32(f32(sqrt(f32((dx² + dy²) + dz²))) + f32(f32(sqrt(f32((ey² + ex²) + ez²)))·0.5)), the roots by
/// `_CIsqrt` (import `0x9EE730`).
fn extents_and_radius(shape: &BodyShape, m: &Motion) -> Result<(Vec4, f32), String> {
    let a = shape.get_aabb(&IDENTITY_TRANSFORM, 0.0)?;
    let ext = [0, 1, 2, 3].map(|k| st(ld(a.max[k]) - ld(a.min[k])));
    let c = [0, 1, 2].map(|k| st(ld(st(ld(a.max[k]) + ld(a.min[k]))) * HALF));
    let d = [0, 1, 2].map(|k| ld(st(ld(c[k]) - ld(m.com_local[k]))));
    let e = ext.map(ld);
    let half = st(ld(st(ld(st((e[1] * e[1] + e[0] * e[0]) + e[2] * e[2])).sqrt())) * HALF);
    let dist = st(ld(st((d[0] * d[0] + d[1] * d[1]) + d[2] * d[2])).sqrt());
    Ok((ext, st(ld(dist) + ld(half))))
}

/// `FUN_008D4C90` (ECX = extents, EDX = entity `+0x10`): e = min(ext.x, ext.y, ext.z) with
/// e = (u > e) ? e : u (`test ah, 0x41`); depth = e < 0.5 ? f32(e·0.2) : 0.1 (`test ah, 5; jp`, so 0.5 and
/// NaN take 0.1).
fn penetration_depth(ext: &Vec4) -> f32 {
    let mut e = ext[0];
    for &u in &ext[1..3] {
        e = if u > e { e } else { u };
    }
    if e < PENETRATION_EXTENT {
        st(ld(e) * PENETRATION_SCALE)
    } else {
        f32::from_bits(PENETRATION_DEPTH)
    }
}

/// `FUN_00415B00` (ESI = a 3×4 inertia, SSE with the roots of `0x401740`): each row's norm before any
/// change, L0 = sqrt((z² + x²) + y²) of row 0, L1 likewise of row 1, L2 = sqrt((z² + y²) + x²) of row 2.
/// Row 0 is scaled by (1/15)/r for the first ratio r = L0·(1/L1), then L0 / L2, that is under 1/15
/// (`comiss`, so not for NaN); row 1 by the ratios (1/L0)·L1, then L1 / L2; row 2 by (1/L0)·L2, then
/// (1/L1)·L2. Then every row, all four lanes, × 16/15.
pub fn clamp_inertia(m: &mut [[f32; 4]; 3]) {
    let sqrt = |x: f32| st(ld(x).sqrt());
    let [r0, r1, r2] = *m;
    let l0 = sqrt((r0[2] * r0[2] + r0[0] * r0[0]) + r0[1] * r0[1]);
    let l1 = sqrt((r1[2] * r1[2] + r1[0] * r1[0]) + r1[1] * r1[1]);
    let l2 = sqrt((r2[2] * r2[2] + r2[1] * r2[1]) + r2[0] * r2[0]);
    let floor = f32::from_bits(INERTIA_RATIO_FLOOR);
    let factor = f32::from_bits(INERTIA_FACTOR);
    let inv_l0 = ONE / l0;
    let inv_l1 = ONE / l1;
    let scale = |row: [f32; 4], ratios: [f32; 2]| -> [f32; 4] {
        let s = ratios.into_iter().find(|&r| floor > r).map(|r| floor / r);
        let row = match s {
            Some(s) => row.map(|v| v * s),
            None => row,
        };
        row.map(|v| v * factor)
    };
    // Each second ratio is formed only when the first does not scale (0x415C99, 0x415D55, 0x415DDF).
    let ratios0 = [inv_l1 * l0, l0 / l2];
    let ratios1 = [inv_l0 * l1, l1 / l2];
    let ratios2 = [inv_l0 * l2, inv_l1 * l2];
    *m = [scale(r0, ratios0), scale(r1, ratios1), scale(r2, ratios2)];
}

/// The inertia diagonal (I00, I11, I22) a motion's setInertiaLocal reads from the 3×4 tensor `m` (`+0x00`,
/// `+0x14`, `+0x28`: box `0x8F60F0`, sphere `0x8F5635`–`0x8F565B`).
fn inertia_diagonal(m: &[[f32; 4]; 3]) -> [f32; 3] {
    [m[0][0], m[1][1], m[2][2]]
}

/// `0x8835E0(x, y)` (x87): (y > x) ? x : y, the smaller of the two; equal or unordered gives y (`fcom;
/// test ah, 0x41; jne`).
fn smaller(x: f32, y: f32) -> f32 {
    if y > x {
        x
    } else {
        y
    }
}

/// `0x8835B0(x, y)` (x87): (y < x) ? x : y, the larger of the two; equal or unordered gives y (`fcom;
/// test ah, 5; jp`).
fn larger(x: f32, y: f32) -> f32 {
    if y < x {
        x
    } else {
        y
    }
}

/// The test of `FUN_008D4E90`'s type 1 entry (`0x8D4F5B`–`0x8D4FDC`) on the 3×4 inertia: a = I00, b = I11,
/// c = I22 copied through float slots; mn = `0x8835E0`(a, `0x8835E0`(b, c)), stored as a float;
/// mx = `0x8835B0`(a, `0x8835B0`(b, c)); the motion is a sphere when mn > mx·0.800000011920929 (`fmul
/// qword [0xB58B88]`, the product kept on the x87 stack; `fcompp; test ah, 0x41; jne` to the box, so
/// equal and unordered give the box).
pub(crate) fn dynamic_motion_is_sphere(inertia: &[[f32; 4]; 3]) -> bool {
    let [a, b, c] = inertia_diagonal(inertia);
    let mn = smaller(a, smaller(b, c));
    let mx = larger(a, larger(b, c));
    ld(mn) > ld(mx) * SPHERE_FRACTION
}

/// The cinfo `FUN_00418320` fills and the ctor `FUN_008D5570` reads.
pub struct Cinfo {
    /// `+0x00`, `+0x04`, `+0x10`, `+0x20`.
    pub filter_info: u32,
    pub shape: Option<BodyShape>,
    pub position: Vec4,
    pub rotation: [f32; 4],
    /// `+0x50`, `+0x80`, `+0x90`.
    pub inertia: [[f32; 4]; 3],
    pub com: Vec4,
    pub mass: f32,
    /// `+0x94`, `+0x98`, `+0x9C`, `+0xA0`, `+0xA4`, `+0xA8`.
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub friction: f32,
    pub restitution: f32,
    pub max_linear_velocity: f32,
    pub max_angular_velocity: f32,
    /// `+0xB0` motionType.
    pub motion_type: u8,
    /// `+0xB3`.
    pub quality: i8,
}

impl Cinfo {
    /// The constructor `0x8D4AD0`: at the origin, unturned, the identity inertia, mass 1, damping 0 and `[0xB58A24]`,
    /// friction `[0xB1499C]`, restitution `[0xB58A20]`, both limits `[0xB58A1C]`, motion type 1, quality 0.
    pub fn new() -> Cinfo {
        Cinfo {
            filter_info: 0,
            shape: None,
            position: [0.0; 4],
            rotation: [0.0, 0.0, 0.0, 1.0],
            inertia: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
            com: [0.0; 4],
            mass: 1.0,
            linear_damping: 0.0,
            angular_damping: f32::from_bits(0x3D4C_CCCD),
            friction: 0.5,
            restitution: f32::from_bits(0x3ECC_CCCD),
            max_linear_velocity: 200.0,
            max_angular_velocity: 200.0,
            motion_type: CINFO_MOTION_DYNAMIC,
            quality: 0,
        }
    }
}

impl Default for Cinfo {
    fn default() -> Cinfo {
        Cinfo::new()
    }
}

/// `FUN_008D4E90(type, position, rotation, mass, inertia, com, maxLin, maxAng, motion)`: the motion of the
/// cinfo's motion type, with `deactivation_class` for the byte `+0xBE` the function does not write. The
/// jump table `0x8D5098` on type − 1 picks the constructor; a type of 0 or past 9 takes the fixed entry
/// (`cmp eax, 8; ja 0x8D5025`).
///
/// | cinfo type | entry | constructor | motion type byte |
/// |---|---|---|---|
/// | 1 | `0x8D4F5B` | the sphere's when [`dynamic_motion_is_sphere`], else the box's | 2 / 4 |
/// | 2 | `0x8D4EB1` | `0x8D5DF0` sphere | 2 |
/// | 3 | `0x8D4F17` | `0x8D5E20` stabilized sphere | 3 |
/// | 4 | `0x8D4ED3` | `0x8F6030` box | 4 |
/// | 5 | `0x8D4F39` | `0x8F5FB0` stabilized box (the box's, then its vtable and type), no test of the inertia | 5 |
/// | 6 | `0x8D4FE1` | `FUN_008F4740` keyframed, maxLin = maxAng = 1e6 (`f32 [0xBEAF40]`) | 6 |
/// | 7, 0, 10.. | `0x8D5025` | `FUN_008EF470` fixed | 7 |
/// | 8 | `0x8D4EF5` | `0x8F5FE0` thin box (the box's, then its vtable and type) | 8 |
/// | 9 | `0x8D500A` | `0x8D5E50` character | 9 |
///
/// Then, for every type but 6 (`cmp ebx, 6; je` at `0x8D5042`), three calls through the motion's vtable:
/// setInertiaLocal (`+0x1C`, `0x8D504F`), setCenterOfMassInLocal (`+0x2C`, `0x8D505D`) and setMass (`+0x0C`,
/// `0x8D506E`); then for every type `+0xBC` and `+0xBD` = the two limits encoded (`FUN_0043D080`,
/// `0x8D507B`, `0x8D508B`).
///
/// The sphere and stabilized-sphere constructors are the motion constructor `0x8DF590` with their vtable
/// and type byte; they write nothing to inertiaAndMassInv (`+0xC0`..`+0xCC`), whose four lanes the two
/// setters here then write.
///
/// The keyframed, fixed and character entries are refused: the virtuals of their vtables are not ported
/// (a fixed body of the rigid-body constructor does not come here: `cmp al, 7` at `0x8D55AF`).
fn motion_factory(c: &Cinfo, deactivation_class: u8) -> Result<Motion, String> {
    let t = c.motion_type;
    let motion_type = match t {
        1 => {
            if dynamic_motion_is_sphere(&c.inertia) {
                MOTION_SPHERE_INERTIA
            } else {
                MOTION_BOX_INERTIA
            }
        }
        2 => MOTION_SPHERE_INERTIA,
        3 => MOTION_STABILIZED_SPHERE_INERTIA,
        4 => MOTION_BOX_INERTIA,
        5 => MOTION_STABILIZED_BOX_INERTIA,
        8 => MOTION_THIN_BOX_INERTIA,
        6 => {
            return Err(format!(
                "FUN_008D4E90: cinfo motion type 6 builds hkpKeyframedRigidMotion (entry 0x8D4FE1, FUN_008F4740, type byte {MOTION_KEYFRAMED}); the keyframed motion's vtable 0xB58C04 is not ported"
            ))
        }
        9 => {
            return Err(format!(
                "FUN_008D4E90: cinfo motion type 9 builds hkpCharacterMotion (entry 0x8D500A, 0x8D5E50, type byte {MOTION_CHARACTER}) and calls its setInertiaLocal, vtable 0xB58B1C slot 7 = 0x8F5B50, which is not ported"
            ))
        }
        _ => {
            return Err(format!(
                "FUN_008D4E90: cinfo motion type {t} builds hkpFixedRigidMotion (entry 0x8D5025, FUN_008EF470, type byte {MOTION_FIXED}) and calls its setInertiaLocal, vtable 0xB592EC slot 7 = 0x8F4660, which is not ported"
            ))
        }
    };
    let mut m = Motion { motion_type, ..Motion::new(c.position, c.rotation, 0, 0, deactivation_class) };
    m.set_inertia_local(inertia_diagonal(&c.inertia));
    set_center_of_mass_in_local(&mut m, c.com);
    m.set_mass(c.mass);
    m.max_linear_velocity = ufloat8::encode(c.max_linear_velocity);
    m.max_angular_velocity = ufloat8::encode(c.max_angular_velocity);
    Ok(m)
}

/// `FUN_00418320` (EAX = node; shape, matrix, quality, filter info, stabilized): the cinfo of node `n`'s mass
/// record. P = L(node)·matrix (`0x418347`–`0x4183A9`); position = P's row 3 with w = 0, rotation
/// `FUN_008231D0`(P). com = CC `+0x28` (w 0), mass `+0x34`, friction `+0x3C`, angularDamping =
/// (CC `+0x44` > 0.8) ? it : 0.8 (`comiss; jbe`), restitution 0, the velocity limits 132 and 3π. A shapeless
/// node with mass above 0 has no body (`0x418539`). Mass above 0: motion type 5 when `stabilized`, else 1
/// (`cmp byte [ebp+0x18], 0; setne al; lea eax, [4*eax + 1]`, `0x418556`–`0x41857E`), the cinfo quality, the
/// inertia the CC tensor transposed (or, with `+0x04` = `FLT_MAX`, `FUN_0094BAF0` from the shape) clamped
/// by `FUN_00415B00`. Otherwise motion type 7 and quality 1 (`0x4186E2`, `0x4186EA`).
fn cinfo(model: &ModelPhysics, n: usize, shape: Option<BodyShape>, matrix: &Matrix, quality: i32, filter_info: u32, stabilized: bool) -> Result<Option<Cinfo>, String> {
    let cc = model.mass(n).ok_or_else(|| format!("node {n} has no mass record"))?;
    let p = d3dx_matrix_multiply(&node_local_matrix(&model.records.nodes[n]), matrix);
    let floor = f32::from_bits(ANGULAR_DAMPING_FLOOR);
    let mut c = Cinfo {
        filter_info,
        shape,
        position: [p[12], p[13], p[14], 0.0],
        rotation: matrix_to_quaternion(&p),
        inertia: [[0.0; 4]; 3],
        com: [cc.center_of_mass[0], cc.center_of_mass[1], cc.center_of_mass[2], 0.0],
        mass: cc.mass,
        linear_damping: 0.0,
        angular_damping: if cc.angular_damping > floor { cc.angular_damping } else { floor },
        friction: cc.friction,
        restitution: 0.0,
        max_linear_velocity: f32::from_bits(MAX_LINEAR_VELOCITY),
        max_angular_velocity: f32::from_bits(MAX_ANGULAR_VELOCITY),
        motion_type: if !above_zero(cc.mass) {
            MOTION_FIXED
        } else if stabilized {
            MOTION_STABILIZED_BOX_INERTIA
        } else {
            CINFO_MOTION_DYNAMIC
        },
        quality: quality as i8,
    };
    if c.shape.is_none() && cc.mass > 0.0 {
        return Ok(None);
    }
    if c.motion_type == MOTION_FIXED {
        c.quality = 1;
        return Ok(Some(c));
    }
    if cc.inertia[0].to_bits() == COMPUTE_INERTIA {
        return Err(format!("node {n}: the mass record asks for the shape's inertia (FUN_0094BAF0, hkpInertiaTensorComputer), which is not ported"));
    }
    let i = &cc.inertia;
    c.inertia = [[i[0], i[3], i[6], 0.0], [i[1], i[4], i[7], 0.0], [i[2], i[5], i[8], 0.0]];
    clamp_inertia(&mut c.inertia);
    Ok(Some(c))
}

/// hkpRigidBody(cinfo) `FUN_008D5570` for the cinfo `FUN_00418320` fills (response 1, delay 0xFFFF, linear
/// damping 0, deactivator 2 and deactivation class 2 from the cinfo ctor `FUN_008D4AD0`; penetration −1).
///
/// Fixed (the cinfo's motion type `+0xB0` is 7, `cmp al, 7` at `0x8D55AF`; `0x8D55B3`): the fixed motion `0x8EF470`, the
/// two limits encoded (`FUN_0043D080`), deactivation class 1 (`0x8DF460`), penetration `0x7F7FFFEE` (the
/// cinfo's −1 is not above 0).
/// Any other type: the motion factory `FUN_008D4E90` ([`motion_factory`]: the cinfo's type 1 gives a sphere
/// or a box motion by the inertia, type 5 a stabilized box; setInertiaLocal, setCenterOfMassInLocal
/// `0x896A40`, setMass, the two limits encoded); deactivation class 2; the velocities 0; penetration −1.
/// Then setDeactivator (`0x8D52D0`, no world), the damping, `FUN_008D4D10` for objectRadius when there is a
/// shape and `FUN_008D4C90` for the penetration depth when it is not above 0, the quality (the cinfo's, here
/// always nonzero), the friction and the restitution.
pub fn construct(c: Cinfo) -> Result<BuiltBody, String> {
    let (motion, mut penetration) = if c.motion_type == MOTION_FIXED {
        let lin = ufloat8::encode(c.max_linear_velocity);
        let ang = ufloat8::encode(c.max_angular_velocity);
        (Motion::new_fixed(c.position, c.rotation, lin, ang, 1), f32::from_bits(FIXED_PENETRATION_DEPTH))
    } else {
        (motion_factory(&c, 2)?, -1.0f32)
    };
    let mut body = RigidBody::new(motion, Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: c.friction, restitution: c.restitution }, u32::MAX, 0xFFFF);
    body.set_deactivator(Deactivator::Spatial, None);
    body.motion.linear_damping = c.linear_damping;
    body.motion.angular_damping = c.angular_damping;
    if let Some(s) = &c.shape {
        let (ext, radius) = extents_and_radius(s, &body.motion)?;
        body.motion.object_radius = radius;
        if !above_zero(penetration) {
            penetration = penetration_depth(&ext);
        }
    }
    Ok(BuiltBody { node: 0, shape: c.shape, collision_filter_info: c.filter_info, quality_type: i16::from(c.quality) as u16, allowed_penetration_depth: penetration, body, link_shape: None })
}

// ───────────────────────────── shapes of a body ─────────────────────────────

/// `FUN_00418000` for a non-top node (`list` ≠ 0): a node with a mass record contributes nothing (`0x41802F`);
/// otherwise M = L(node)·M_parent (`FUN_0041BE30`, `0x835E80`, `D3DXMatrixMultiply` at `0x41811A`), the
/// children by first-child and next-sibling links (`0x41811F`–`0x41814E`), then the node's own shape when its
/// record's pass bit (`+0x10` bit 0) is `flag` (`0x418182`), placed by M (`FUN_00417C60`).
fn collect(model: &ModelPhysics, n: usize, parent: &Matrix, flag: u32, list: &mut Vec<(BodyShape, Option<usize>)>) -> Result<(), String> {
    if model.records.nodes[n].mass.is_some() {
        return Ok(());
    }
    let m = d3dx_matrix_multiply(&node_local_matrix(&model.records.nodes[n]), parent);
    collect_children(model, n, &m, flag, list)?;
    own_shape(model, n, &m, flag, list)
}

fn collect_children(model: &ModelPhysics, n: usize, m: &Matrix, flag: u32, list: &mut Vec<(BodyShape, Option<usize>)>) -> Result<(), String> {
    let mut c = model.records.nodes[n].first_child;
    while let Some(i) = c {
        collect(model, i, m, flag, list)?;
        c = model.records.nodes[i].next_sibling;
    }
    Ok(())
}

fn own_shape(model: &ModelPhysics, n: usize, m: &Matrix, flag: u32, list: &mut Vec<(BodyShape, Option<usize>)>) -> Result<(), String> {
    if let Some((shape, pass)) = model.node_shape(n)? {
        if pass & 1 == flag {
            list.push((place(m, shape), Some(n)));
        }
    }
    Ok(())
}

/// `FUN_00418000` for the top node (`list` = 0, `0x418040`–`0x4180F7`): a new list, M = identity·M_parent,
/// the children and the node's own shape as for any node, then `FUN_00418200`.
fn top_shape(model: &ModelPhysics, n: usize, parent: &Matrix, flag: u32, extra: Option<BodyShape>) -> Result<Option<(BodyShape, Option<usize>)>, String> {
    let mut list = Vec::new();
    let m = d3dx_matrix_multiply(&IDENTITY_MATRIX, parent);
    collect_children(model, n, &m, flag, &mut list)?;
    own_shape(model, n, &m, flag, &mut list)?;
    finish_list(list, flag, extra)
}

/// `FUN_00417DD0` (the merged model, entry `0x417DD0` → `0x56F216` → `0x417DDB`): for each root whose bit is
/// set, M_r = L(root)·(W(parent)·M) (`0x417E62`–`0x417ED0`); its children with M_r; its own shape placed by
/// W(parent)·M, without its own local (`0x417F29`); then `FUN_00418200`.
fn merged_shape(model: &ModelPhysics, parent: &Matrix, enable: &EnableBits, flag: u32, extra: Option<BodyShape>) -> Result<Option<(BodyShape, Option<usize>)>, String> {
    let nodes = &model.records.nodes;
    let mut list = Vec::new();
    for r in model.records.roots() {
        if !enable.test(nodes, r)? {
            continue;
        }
        let pw = d3dx_matrix_multiply(&node_world_matrix(nodes, nodes[r].parent), parent);
        let mr = d3dx_matrix_multiply(&node_local_matrix(&nodes[r]), &pw);
        collect_children(model, r, &mr, flag, &mut list)?;
        own_shape(model, r, &pw, flag, &mut list)?;
    }
    finish_list(list, flag, extra)
}

/// `FUN_00418200` (flag; EAX = extra, ESI = list): the extra shape is appended when there is one and
/// (flag = 0 or the list is not empty); two or more shapes, or one with alternate type 9 (bv-tree), make a
/// list; one shape is returned as it is; none gives no shape.
fn finish_list(mut list: Vec<(BodyShape, Option<usize>)>, flag: u32, extra: Option<BodyShape>) -> Result<Option<(BodyShape, Option<usize>)>, String> {
    if let Some(e) = extra {
        if flag == 0 || !list.is_empty() {
            list.push((e, None));
        }
    }
    if list.len() >= 2 || (list.len() == 1 && has_alternate_type(list[0].0.shape_type(), 9)) {
        return Ok(Some((BodyShape::List(BodyList::new(list)?), None)));
    }
    Ok(list.pop())
}

// ───────────────────────────── filters ─────────────────────────────

/// The REQ fields the filter reads.
struct Req<'a> {
    layers: &'a [Option<i32>; 8],
    enable: &'a EnableBits,
    layer_global: i32,
}

impl Req<'_> {
    /// The layer record's dword at REQ offset `off`.
    fn slot(&self, off: usize) -> Result<i32, String> {
        self.layers[off / 4].ok_or_else(|| format!("the layer selector reads layer record slot +0x{off:02X}, which the caller does not set"))
    }
}

/// The layer selector at `0x247ECD0` (the runtime target of `FUN_0041AE80`'s slot `[0x245954C]`; EAX = node,
/// ESI = REQ). No node: R+0x1C when it is not negative, else R+0x08. Otherwise f = the shape record's `+0x14`
/// and kind its `+0x30`: f = 0 → R+0x08; f & 0x10 → 0; f & 0x40 → kind 4 ? R+0x08 : the global at
/// `0x2460574`; f & 0x08 → kind 4 ? R+0x08 : R+0x18; f & 0x04 → (f & 2) ? ((f & 0x20) ? R+0x08 : R+0x0C) :
/// ((f & 0x20) ? R+0x00 : R+0x04); else (f & 2) ? ((f & 0x20) ? R+0x10 : R+0x14) : 24. A record slot taken
/// from R+0x18, R+0x00..R+0x14 that is −1 gives R+0x08 (`0x247ED65`).
fn select_layer(model: &ModelPhysics, req: &Req, node: Option<usize>) -> Result<i32, String> {
    let r = |off: usize| req.slot(off);
    let Some(n) = node else {
        let v = r(0x1C)?;
        return if v >= 0 { Ok(v) } else { r(0x08) };
    };
    match selector(model, n)? {
        Selected::Slot { offset, default_on_minus_one } => {
            let v = r(offset)?;
            if default_on_minus_one && v == -1 {
                r(0x08)
            } else {
                Ok(v)
            }
        }
        Selected::Zero => Ok(0),
        Selected::Global => Ok(req.layer_global),
        Selected::Disabled => Ok(DISABLED_LAYER as i32),
    }
}

/// What the layer selector takes for a node's shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selected {
    /// The layer record's dword at REQ `offset`, replaced by `+0x08`'s when it is −1 and
    /// `default_on_minus_one` (`0x247ED65`).
    Slot { offset: usize, default_on_minus_one: bool },
    /// Layer 0 (flags `0x10`).
    Zero,
    /// The global at `0x2460574` (flags `0x40` on a non-mesh shape).
    Global,
    /// Layer 24 (no flag the selector tests).
    Disabled,
}

/// The selector's decision for node `n`'s shape record (flags `+0x14`, kind `+0x30`): f = 0 → `+0x08`;
/// f & 0x10 → 0; f & 0x40 → kind 4 ? `+0x08` : the global; f & 0x08 → kind 4 ? `+0x08` : `+0x18`; f &
/// 0x04 → (f & 2) ? ((f & 0x20) ? `+0x08` : `+0x0C`) : ((f & 0x20) ? `+0x00` : `+0x04`); else (f & 2) ?
/// ((f & 0x20) ? `+0x10` : `+0x14`) : 24; the slots of the last three rows fall back to `+0x08` on −1.
pub fn selector(model: &ModelPhysics, n: usize) -> Result<Selected, String> {
    let s = model.records.nodes[n].shape.ok_or_else(|| format!("layer selector on node {n}, which has no shape record"))?;
    let rec = &model.records.shapes[s];
    let (f, kind) = (rec.layer_flags(), rec.kind());
    let slot = |offset: usize, default_on_minus_one: bool| Selected::Slot { offset, default_on_minus_one };
    Ok(if f == 0 {
        slot(0x08, false)
    } else if f & 0x10 != 0 {
        Selected::Zero
    } else if f & 0x40 != 0 {
        if kind == 4 {
            slot(0x08, false)
        } else {
            Selected::Global
        }
    } else if f & 0x08 != 0 {
        if kind == 4 {
            slot(0x08, false)
        } else {
            slot(0x18, true)
        }
    } else if f & 0x04 != 0 {
        slot(
            match (f & 2 != 0, f & 0x20 != 0) {
                (true, true) => 0x08,
                (true, false) => 0x0C,
                (false, true) => 0x00,
                (false, false) => 0x04,
            },
            true,
        )
    } else if f & 0x02 != 0 {
        slot(if f & 0x20 != 0 { 0x10 } else { 0x14 }, true)
    } else {
        Selected::Disabled
    })
}

/// The layer the selector `0x247ECD0` gives an enabled node `n`'s shape under `layer_record` and the
/// global `0x2460574` (`layer_global`), as [`build_bodies`]' filter takes it: 0 when the record's
/// `+0x08` is negative (`0x41AD9F`), else the selector's.
pub fn node_layer(model: &ModelPhysics, layer_record: &[Option<i32>; 8], layer_global: i32, n: usize) -> Result<i32, String> {
    let enable = EnableBits { words: Vec::new() };
    let req = Req { layers: layer_record, enable: &enable, layer_global };
    if req.slot(0x08)? < 0 {
        return Ok(0);
    }
    select_layer(model, &req, Some(n))
}

/// `FUN_0041ACD0(req, shape, group, subsystem, update = 0)`: filter info = ((group << 11) | subsystem) << 5 |
/// layer. No shape: layer 0 (`0x41ACDC`). A list (alternate type 10): per key in order, the child's node
/// (userData) enabled or absent → layer 0 when R+0x08 < 0, else the selector's; disabled → 24, written
/// with `0x8C8860`; the body's layer is the one the enabled children share, where a 0 so far takes the next
/// child's layer (`0x41ADBC`–`0x41ADD3`), 24 never counts, and two different ones give 0. One shape: its node
/// disabled → 24; else R+0x08 < 0 → 0, else the selector's.
fn filter(model: &ModelPhysics, req: &Req, shape: Option<&mut BodyShape>, node: Option<usize>, group: u16, subsystem: u32) -> Result<u32, String> {
    let base = ((u32::from(group) << 11) | subsystem) << 5;
    let nodes = &model.records.nodes;
    let Some(shape) = shape else { return Ok(base) };
    let enabled = |n: Option<usize>| -> Result<bool, String> {
        match n {
            Some(n) => req.enable.test(nodes, n),
            None => Ok(true),
        }
    };
    let layer_of = |n: Option<usize>| -> Result<u32, String> {
        if req.slot(0x08)? < 0 {
            Ok(0)
        } else {
            Ok(select_layer(model, req, n)? as u32)
        }
    };
    if let BodyShape::List(list) = shape {
        let (mut consistent, mut common) = (true, 0u32);
        for c in &mut list.children {
            let layer = if enabled(c.node)? { layer_of(c.node)? } else { DISABLED_LAYER };
            if consistent && layer != DISABLED_LAYER {
                if common == 0 || layer == common {
                    common = layer;
                } else {
                    consistent = false;
                }
            }
            c.collision_filter_info = base | layer;
        }
        return Ok(base | if consistent { common } else { 0 });
    }
    let layer = if enabled(node)? { layer_of(node)? } else { DISABLED_LAYER };
    Ok(base | layer)
}

/// `FUN_0041B9F0`: the body's layer is 19, or a list child's is (`0x41BA4D`).
fn has_attachment_layer(b: &BuiltBody) -> bool {
    if b.collision_filter_info & 0x1F == ATTACHMENT_LAYER {
        return true;
    }
    matches!(&b.shape, Some(BodyShape::List(l)) if l.children.iter().any(|c| c.collision_filter_info & 0x1F == ATTACHMENT_LAYER))
}

// ───────────────────────────── building ─────────────────────────────

/// `FUN_0041AF50` (ECX = model, EAX = owner): the instance's 17 system-group slots.
fn system_groups(model: &ModelPhysics, groups: SystemGroups) -> [u16; GROUP_SLOTS] {
    match groups {
        SystemGroups::Owner(slots) => slots,
        SystemGroups::Allocate { counter } => {
            let mut used = [false; GROUP_SLOTS];
            used[0] = true;
            used[1] = true;
            for r in model.records.roots() {
                let slot = ((model.mass(r).expect("a root has a mass record").flags >> 5) & 15) as usize;
                if slot > 1 {
                    used[slot] = true;
                }
            }
            let mut slots = [0u16; GROUP_SLOTS];
            for (s, u) in slots.iter_mut().zip(used) {
                if u {
                    *s = next_system_group(counter);
                }
            }
            slots
        }
    }
}

/// `FUN_0041B040`: the owner merges, every enabled root's mass is not 0 (`ucomiss`, so NaN passes), and at
/// least two roots are enabled. A merged build makes no joints (`0x41B1B1`).
pub fn merges(model: &ModelPhysics, args: &BuildArgs) -> Result<bool, String> {
    if !args.owner_merges {
        return Ok(false);
    }
    let mut enabled = 0;
    for r in model.records.roots() {
        if args.enable.test(&model.records.nodes, r)? {
            enabled += 1;
            if model.mass(r).expect("a root has a mass record").mass == 0.0 {
                return Ok(false);
            }
        }
    }
    Ok(enabled >= 2)
}

/// What `FUN_0041B0D0` hands every body of one build.
#[derive(Clone, Copy)]
struct Build<'a> {
    model: &'a ModelPhysics,
    args: &'a BuildArgs,
    slots: [u16; GROUP_SLOTS],
    /// REQ `+0x24` after the promotion.
    quality: i32,
    /// REQ `+0x31`.
    merged: bool,
}

/// `FUN_0041A890` for node `n`: the shape (`FUN_00417DD0` merged, else `FUN_00418000` with the identity and
/// an all-ones bitset) of pass 0, or, with [`BuildArgs::two_pass`], of pass 1 with the pass-0 shape kept as
/// the link's second shape and pass 0 as the body's when pass 1 gives none; no body for a shapeless node of
/// mass above 0 (`0x41AA14`), the group of the node's slot, the filter, the cinfo and the ctor; a nonzero
/// initial velocity is not covered.
fn build_node(build: &Build, n: usize, matrix: &Matrix, extra: Option<BodyShape>) -> Result<Option<BuiltBody>, String> {
    let Build { model, args, slots, quality, merged } = *build;
    let pass = |flag: u32, extra: Option<BodyShape>| if merged { merged_shape(model, &IDENTITY_MATRIX, &args.enable, flag, extra) } else { top_shape(model, n, &IDENTITY_MATRIX, flag, extra) };
    let (placed, link_shape) = match if args.two_pass { pass(1, extra.clone())? } else { None } {
        Some(first) => (Some(first), pass(0, None)?),
        None => (pass(0, extra)?, None),
    };
    let cc = model.mass(n).ok_or_else(|| format!("node {n} has no mass record"))?;
    if placed.is_none() && cc.mass > 0.0 {
        return Ok(None);
    }
    let group = slots[((cc.flags >> 5) & 15) as usize];
    let req = Req { layers: &args.layer_record, enable: &args.enable, layer_global: args.layer_global };
    let (mut shape, shape_node) = match placed {
        Some((s, node)) => (Some(s), node),
        None => (None, None),
    };
    if let Some(BodyShape::List(list)) = &mut shape {
        for c in &mut list.children {
            let record = c.node.and_then(|n| model.records.nodes[n].shape);
            c.materials = record.map(|s| model.records.shapes[s].materials.clone()).unwrap_or_default();
        }
    }
    // The second shape goes through the same filter first, its answer unused (`0x41AA8D`), then the body's (`0x41AA9F`).
    let link_shape = match link_shape {
        Some((mut s, node)) => {
            filter(model, &req, Some(&mut s), node, group, args.subsystem_bits)?;
            Some(s)
        }
        None => None,
    };
    let fi = filter(model, &req, shape.as_mut(), shape_node, group, args.subsystem_bits)?;
    let Some(c) = cinfo(model, n, shape, matrix, quality, fi, args.stabilized)? else { return Ok(None) };
    let mut b = construct(c)?;
    b.node = n;
    b.link_shape = link_shape;
    if has_attachment_layer(&b) {
        return Err(format!("node {n}: a layer-19 body gets the attachment of 0x41B670 (SecuROM-moved), which is not ported"));
    }
    if b.body.motion.motion_type != MOTION_FIXED {
        let v = cc.linear_velocity.iter().chain(&cc.angular_velocity);
        if v.into_iter().any(|x| *x != 0.0) {
            return Err(format!("node {n}: the mass record's initial velocity goes through D3DXVec3TransformNormal (0x41AB93), which is outside the image"));
        }
    }
    Ok(Some(b))
}

/// The root hashes `0x41A6F3`–`0x41A70D` and `0x41AAD8`–`0x41AAEE` test: the merged build's choice, and the
/// bodies whose link `0x41A890` puts at the front of the owner's links.
const FRONT_ROOT_HASHES: [u32; 3] = [0x255E_AB53, 0x75F1_F74D, 0x765C_D254];

/// The owner's link list (`owner + 0x4C`, count `+0x50`, capacity `+0x54`) taking the link of one more
/// body: `0x433B10` → the owner's slot `+0xA8` `0x430C90(link, front)` → `0x41EF40` (moved body
/// `0x5A34C0`). A first build's list has no room at any add (it grows to count + 1, and holds one link
/// inline at capacity 0), so `front` puts the link at index 0 with the others after it in their order
/// (the copy offset `[0x245FEB0]` = 1 in the captures), and otherwise at the end.
fn add_link<T>(links: &mut Vec<T>, link: T, front: bool) {
    if front {
        links.insert(0, link);
    } else {
        links.push(link);
    }
}

/// `FUN_0041B0D0`: the bodies of one owner's first build, in the order the owner's links take them, and
/// the instance's system-group slots.
///
/// Quality 3 or 4 becomes 4 when [`BuildArgs::quality_promotion`] is set; the groups (`FUN_0041AF50`); the
/// merge test (`FUN_0041B040`). Merged: one body for the last-found root, scanning from the end, whose hash
/// is `0x255EAB53`, `0x75F1F74D` or `0x765CD254`, else the first enabled root (`0x41A6AA`–`0x41A71F`), with
/// the matrix as given. Otherwise one body per enabled root in order (`0x41A749`–`0x41A7C2`), each with
/// W(root's parent)·matrix, the extra shape only on the first; a body whose root's hash is one of those
/// three goes to the front of the links, the others to the end ([`add_link`]; `0x41AAD8`–`0x41AB08`).
pub fn build_bodies(model: &ModelPhysics, args: &BuildArgs, groups: SystemGroups) -> Result<(Vec<BuiltBody>, [u16; GROUP_SLOTS]), String> {
    let quality = if args.quality_promotion && (3..=4).contains(&args.quality) { 4 } else { args.quality };
    let slots = system_groups(model, groups);
    let merged = merges(model, args)?;
    let build = Build { model, args, slots, quality, merged };
    let nodes = &model.records.nodes;
    let mut out = Vec::new();
    if merged {
        let mut chosen = None;
        for r in model.records.roots().into_iter().rev() {
            if args.enable.test(nodes, r)? {
                chosen = Some(r);
                if FRONT_ROOT_HASHES.contains(&nodes[r].hash) {
                    break;
                }
            }
        }
        if let Some(r) = chosen {
            out.extend(build_node(&build, r, &args.matrix, args.extra_shape.clone())?);
        }
        return Ok((out, slots));
    }
    let mut extra = args.extra_shape.clone();
    for r in model.records.roots() {
        if !args.enable.test(nodes, r)? {
            continue;
        }
        let m = d3dx_matrix_multiply(&node_world_matrix(nodes, nodes[r].parent), &args.matrix);
        if let Some(b) = build_node(&build, r, &m, extra.take())? {
            add_link(&mut out, b, FRONT_ROOT_HASHES.contains(&nodes[r].hash));
        }
    }
    Ok((out, slots))
}

/// CreatePhysics `FUN_00430E90`'s build and mass step: [`build_bodies`], then on the first link's body when
/// it is not fixed and 0 ≤ `mass` (`0x431021`–`0x431066`): `mass` = 0 calls `FUN_0041D490` (setMotionType
/// 7, not ported, an error); otherwise setMass (`FUN_008D4BF0`, the motion's vtable `+0x0C`) and
/// `FUN_00415EB0`. Neither picks the motion type again: a sphere motion stays one.
pub fn create_physics(model: &ModelPhysics, args: &BuildArgs, groups: SystemGroups, mass: f32) -> Result<(Vec<BuiltBody>, [u16; GROUP_SLOTS]), String> {
    let (mut bodies, slots) = build_bodies(model, args, groups)?;
    first_link_mass(model, &mut bodies, mass)?;
    Ok((bodies, slots))
}

/// CreatePhysics's mass step on the built `bodies` (in the owner's link order, [`build_bodies`]): on the
/// first link's body ([`first_link_sets_motion_type`] is the case that calls `FUN_0041D490`, an error).
pub fn first_link_mass(model: &ModelPhysics, bodies: &mut [BuiltBody], mass: f32) -> Result<(), String> {
    if first_link_sets_motion_type(bodies, mass) {
        println!("[unported] 0x006B15E0 setMotionType(7) of CreatePhysics with mass 0 (0x41D490 -> 0x8D50D0)");
        return Err("CreatePhysics with mass 0 calls FUN_0041D490 (setMotionType 7), which is not ported".into());
    }
    if let Some(b) = bodies.first_mut() {
        if b.body.motion.motion_type != MOTION_FIXED && 0.0 <= mass {
            b.body.motion.set_mass(mass);
            rescale_inertia(model, b)?;
        }
    }
    Ok(())
}

/// Whether CreatePhysics's mass step takes the `FUN_0041D490` branch: the first link's body is not fixed and
/// `mass` is 0.
pub fn first_link_sets_motion_type(bodies: &[BuiltBody], mass: f32) -> bool {
    bodies.first().is_some_and(|b| b.body.motion.motion_type != MOTION_FIXED && mass == 0.0)
}

/// `FUN_00415EB0` (EDI = body): with M = the mass record's mass of the body's node (skipped when 0,
/// `ucomiss; jnp`), r = getMass()/M on the x87 stack (getMass `0x8DF470` returns f32(1/invMass)) and
/// rf = f32(r); the 3×4 inertia rows are the record's columns, I0·rf, I3·rf, I1·rf, I4·rf, I2·rf (SSE) and
/// f32(r·I6), f32(I7·r), f32(I8·r), f32(r·I5) (x87); `FUN_00415B00`; setInertiaLocal (`FUN_008D4C50`, a jump
/// to the motion's vtable `+0x1C`).
fn rescale_inertia(model: &ModelPhysics, b: &mut BuiltBody) -> Result<(), String> {
    let cc = model.mass(b.node).ok_or_else(|| format!("node {} has no mass record", b.node))?;
    if cc.mass == 0.0 {
        return Ok(());
    }
    let r = ld(b.body.motion.mass()) / ld(cc.mass);
    let rf = st(r);
    let i = &cc.inertia;
    let mut m = [[i[0] * rf, i[3] * rf, st(r * ld(i[6])), 0.0], [i[1] * rf, i[4] * rf, st(ld(i[7]) * r), 0.0], [i[2] * rf, st(r * ld(i[5])), st(ld(i[8]) * r), 0.0]];
    clamp_inertia(&mut m);
    b.body.motion.set_inertia_local(inertia_diagonal(&m));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row whose norm is under 1/15 of another's is raised to 1/15 of it before the 16/15 factor; the
    /// identity quaternion of the identity matrix carries the −0 vector part `FUN_008231D0` writes.
    #[test]
    fn the_inertia_clamp_and_the_identity_quaternion() {
        let mut m = [[1.0, 0.0, 0.0, 0.0], [0.0, 30.0, 0.0, 0.0], [0.0, 0.0, 30.0, 0.0]];
        clamp_inertia(&mut m);
        let f = f32::from_bits(INERTIA_FACTOR);
        assert_eq!(m[1][1], 30.0 * f);
        assert_eq!(m[0][0], (1.0 * (f32::from_bits(INERTIA_RATIO_FLOOR) / ((ONE / 30.0) * 1.0))) * f);
        let q = matrix_to_quaternion(&IDENTITY_MATRIX);
        assert_eq!(q.map(f32::to_bits), [0x8000_0000, 0x8000_0000, 0x8000_0000, 0x3F80_0000]);
    }

    fn cinfo_of(motion_type: u8, diagonal: [f32; 3]) -> Cinfo {
        Cinfo {
            filter_info: 0,
            shape: None,
            position: [1.0, 2.0, 3.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            inertia: [[diagonal[0], 0.0, 0.0, 0.0], [0.0, diagonal[1], 0.0, 0.0], [0.0, 0.0, diagonal[2], 0.0]],
            com: [0.0; 4],
            mass: 4.0,
            linear_damping: 0.0,
            angular_damping: 0.8,
            friction: 0.5,
            restitution: 0.0,
            max_linear_velocity: f32::from_bits(MAX_LINEAR_VELOCITY),
            max_angular_velocity: f32::from_bits(MAX_ANGULAR_VELOCITY),
            motion_type,
            quality: 1,
        }
    }

    /// The motion factory's table `0x8D5098`: type 1 picks the sphere only when the smallest diagonal
    /// inertia is over 0.800000011920929 of the largest (8 against 10 is not: the product is past 8);
    /// types 2 to 5 and 8 take their constructor whatever the inertia; the sphere types store one inverse
    /// inertia, 1 over the largest, the box types one per axis; setMass and the encoded limits follow.
    #[test]
    fn the_motion_factory_follows_its_jump_table() {
        let inv = |x: f32| st(1.0 / ld(x));
        let per_axis = |d: [f32; 3]| d.map(inv);
        let of_largest = |d: [f32; 3]| [inv(d[0].max(d[1]).max(d[2])); 3];
        let (round, flat, edge, cube) = ([10.0, 9.0, 8.5], [10.0, 9.0, 7.5], [10.0, 8.0, 9.0], [6.0, 6.0, 6.0]);
        let cases: [(u8, [f32; 3], u8); 11] = [
            (1, round, MOTION_SPHERE_INERTIA),
            (1, cube, MOTION_SPHERE_INERTIA),
            (1, flat, MOTION_BOX_INERTIA),
            (1, edge, MOTION_BOX_INERTIA),
            (2, flat, MOTION_SPHERE_INERTIA),
            (3, flat, MOTION_STABILIZED_SPHERE_INERTIA),
            (4, round, MOTION_BOX_INERTIA),
            (5, round, MOTION_STABILIZED_BOX_INERTIA),
            (5, flat, MOTION_STABILIZED_BOX_INERTIA),
            (8, round, MOTION_THIN_BOX_INERTIA),
            (8, flat, MOTION_THIN_BOX_INERTIA),
        ];
        for (cinfo_type, diagonal, motion_type) in cases {
            let m = motion_factory(&cinfo_of(cinfo_type, diagonal), 2).unwrap_or_else(|e| panic!("cinfo type {cinfo_type}: {e}"));
            assert_eq!(m.motion_type, motion_type, "cinfo type {cinfo_type}, inertia {diagonal:?}");
            let sphere = matches!(motion_type, MOTION_SPHERE_INERTIA | MOTION_STABILIZED_SPHERE_INERTIA);
            let want = if sphere { of_largest(diagonal) } else { per_axis(diagonal) };
            assert_eq!(m.inertia_and_mass_inv, [want[0], want[1], want[2], 0.25], "cinfo type {cinfo_type}, inertia {diagonal:?}");
            assert_eq!((m.max_linear_velocity, m.max_angular_velocity, m.deactivation_class), (ufloat8::encode(132.0), ufloat8::encode(f32::from_bits(MAX_ANGULAR_VELOCITY)), 2));
        }
        for (cinfo_type, entry) in [(6u8, "entry 0x8D4FE1"), (9, "entry 0x8D500A"), (7, "entry 0x8D5025"), (0, "entry 0x8D5025"), (10, "entry 0x8D5025"), (0xFF, "entry 0x8D5025")] {
            let e = motion_factory(&cinfo_of(cinfo_type, round), 2).expect_err("a motion type whose vtable is not ported");
            assert!(e.starts_with(&format!("FUN_008D4E90: cinfo motion type {cinfo_type} builds ")) && e.contains(entry), "{e}");
        }
    }

    /// A first build's links: a front link goes before every link so far, the others after them; the
    /// front ones end in the reverse of their build order, ahead of the rest in theirs.
    #[test]
    fn front_links_go_before_the_links_built_so_far() {
        let mut links = Vec::new();
        for (i, front) in [false, true, false, true, false].into_iter().enumerate() {
            add_link(&mut links, i, front);
        }
        assert_eq!(links, [3, 1, 0, 2, 4]);
    }

    /// The penetration depth is 0.2 of the smallest extent under 0.5, else 0.1.
    #[test]
    fn the_penetration_depth_rule() {
        assert_eq!(penetration_depth(&[2.0, 0.25, 1.0, 0.0]), st(ld(0.25) * 0.2));
        assert_eq!(penetration_depth(&[2.0, 0.5, 1.0, 0.0]).to_bits(), PENETRATION_DEPTH);
    }
}

/// The lane p2_physics_1's tests of this file's private items: each runs the exe's bytes (`tests/fn_vectors/<va>.vec`,
/// written by `mercs2_probe fn-vectors`) and compares the port's item on the same inputs, every returned row, bit for bit
/// (the NaN rules of the lane brief are in [`assert_agree`]).
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The quiet bit of a single-precision NaN.
    const QUIET: u32 = 0x0040_0000;

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every row of the file returned: a `fault`, `limit`, `left` or `badstack` row is a failure of the vectors.
    fn returned(v: &Vectors) -> Vec<&Case> {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case of the vectors file returned");
        ok
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Four lanes of floats at `off`.
    fn lanes(b: &[u8], off: usize) -> [f32; 4] {
        core::array::from_fn(|k| f32::from_bits(word(b, off + 4 * k)))
    }

    /// Writes four lanes of floats at `off`.
    fn put(b: &mut [u8], off: usize, v: [f32; 4]) {
        for (k, lane) in v.iter().enumerate() {
            b[off + 4 * k..off + 4 * k + 4].copy_from_slice(&lane.to_bits().to_le_bytes());
        }
    }

    fn is_nan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// A row is a signalling-NaN row when a float input is a signalling NaN (exponent all ones, mantissa not zero,
    /// quiet bit clear): the harness keeps those bits and the processor quiets them (lane brief, NaN section one).
    fn signalling_nan_row(c: &Case) -> bool {
        c.inputs.iter().any(|b| (0..b.len()).step_by(4).any(|off| is_nan(word(b, off)) && word(b, off) & QUIET == 0))
    }

    /// The exe's and the port's dword agree: bit for bit, or on a signalling-NaN row both NaNs with the quiet bit set
    /// (lane brief, NaN section one), or the exe's invalid-operation NaN `0xFFC00000` against the arm64 `0x7FC00000`
    /// (lane brief, NaN section two: this machine is not an x86).
    fn same_float(exe: u32, port: u32, snan_row: bool) -> bool {
        if exe == port {
            return true;
        }
        let quiet = |x: u32| if snan_row && is_nan(x) { x | QUIET } else { x };
        if quiet(exe) == quiet(port) {
            return true;
        }
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    /// Every dword of the captured buffer `exe` agrees with `port`, as [`same_float`] says.
    fn assert_agree(exe: &[u8], port: &[u8], snan_row: bool) {
        assert_eq!(exe.len(), port.len());
        for off in (0..exe.len()).step_by(4) {
            let (e, p) = (word(exe, off), word(port, off));
            assert!(same_float(e, p, snan_row), "dword at {off:#x}: exe {e:#010x}, port {p:#010x}");
        }
    }

    /// The motion's hkMotionState at `s` (the motion's `+0x10`, 0x90 bytes) as the fields of a [`Motion`]: the three
    /// rotation columns (`+0x00`, `+0x10`, `+0x20`), the translation (`+0x30`), com0 (`+0x40`), com1 (`+0x50`), rot0
    /// (`+0x60`), rot1 (`+0x70`), comLocal (`+0x80`).
    fn motion_from_state(s: &[u8]) -> Motion {
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
        m.rotation = [lanes(s, 0x00), lanes(s, 0x10), lanes(s, 0x20)];
        m.translation = lanes(s, 0x30);
        m.com0 = lanes(s, 0x40);
        m.com1 = lanes(s, 0x50);
        m.rot0 = lanes(s, 0x60);
        m.rot1 = lanes(s, 0x70);
        m.com_local = lanes(s, 0x80);
        m
    }

    /// The inverse of [`motion_from_state`].
    fn state_of(m: &Motion, s: &mut [u8]) {
        put(s, 0x00, m.rotation[0]);
        put(s, 0x10, m.rotation[1]);
        put(s, 0x20, m.rotation[2]);
        put(s, 0x30, m.translation);
        put(s, 0x40, m.com0);
        put(s, 0x50, m.com1);
        put(s, 0x60, m.rot0);
        put(s, 0x70, m.rot1);
        put(s, 0x80, m.com_local);
    }

    /// `0x00896A40(com, state)`, cdecl, void. Its captures are `eax` and the state. `eax` is not compared: after
    /// `lea eax,[esp+0x10]` (0x896AA4) it holds a stack address of the exe's own temporary, and the function returns
    /// nothing. The test covers the state (every byte the function writes, and the rest left as they were): the
    /// port's [`set_center_of_mass_in_local`] on the same motion.
    #[test]
    fn fn_00896a40_sets_com_local_and_turns_the_delta_into_com0_and_com1() {
        let v = load(include_str!("../../tests/fn_vectors/00896a40.vec"), "0x00896a40");
        let ok = returned(&v);
        assert_eq!(ok.len(), 64);
        for c in ok {
            let mut state = c.inputs[1].clone();
            let mut m = motion_from_state(&state);
            set_center_of_mass_in_local(&mut m, lanes(&c.inputs[0], 0));
            state_of(&m, &mut state);
            assert_agree(&c.outputs[1], &state, signalling_nan_row(c));
        }
    }

    /// `0x008DF3C0(com)` on the motion (thiscall, `ret 4`): it passes `[esp+4]` and `this+0x10` to `0x896A40`. The port
    /// has no item of its own for the forwarder: the port calls [`set_center_of_mass_in_local`] on the motion
    /// (`set_center_of_mass`). The captures are `eax` (the com pointer it was given, passed through) and the motion's
    /// 0xA0 bytes: `+0x00..+0x10` and `+0xA0..` are the exe's, unchanged; `+0x10..+0xA0` is the state. `eax` is
    /// compared only for being the same in every row (a harness address, not a value of the port).
    #[test]
    fn fn_008df3c0_hands_the_com_and_the_state_to_the_centre_of_mass_update() {
        let v = load(include_str!("../../tests/fn_vectors/008df3c0.vec"), "0x008df3c0");
        let ok = returned(&v);
        assert_eq!(ok.len(), 64);
        let eax0 = word(&ok[0].outputs[0], 0);
        for c in ok {
            assert_eq!(word(&c.outputs[0], 0), eax0, "eax is the com pointer passed through, the same in every row");
            let mut motion = c.inputs[0].clone();
            let mut m = motion_from_state(&motion[0x10..0xA0]);
            set_center_of_mass_in_local(&mut m, lanes(&c.inputs[1], 0));
            state_of(&m, &mut motion[0x10..0xA0]);
            assert_agree(&c.outputs[1], &motion, signalling_nan_row(c));
        }
    }

    /// The x87 top of stack of a captured `st0` (ten bytes, an 80-bit extended value) as the single-precision bits it
    /// holds. Every value the vectors of this file take is a single-precision value (a loaded float, or an exact copy of
    /// one), so the conversion must be exact; anything else fails here.
    fn st0_f32_bits(b: &[u8]) -> u32 {
        let mant = u64::from_le_bytes(b[0..8].try_into().expect("eight mantissa bytes"));
        let se = u16::from_le_bytes([b[8], b[9]]);
        let sign = u32::from(se >> 15) << 31;
        let exp = i32::from(se & 0x7FFF);
        if exp == 0x7FFF {
            let fraction = ((mant >> 40) as u32) & 0x7F_FFFF;
            if mant << 1 == 0 {
                return sign | 0x7F80_0000;
            }
            assert!(fraction != 0, "a NaN keeps a fraction in single precision");
            return sign | 0x7F80_0000 | fraction;
        }
        if mant == 0 {
            return sign;
        }
        // The value is mant · 2^(e − 63) with e the unbiased exponent, mant's top bit the integer bit.
        let e = exp - 16383;
        if (-126..=127).contains(&e) {
            assert_eq!(mant & ((1 << 40) - 1), 0, "the value is exact in single precision");
            return sign | (((e + 127) as u32) << 23) | (((mant >> 40) as u32) & 0x7F_FFFF);
        }
        let s = -(e + 86);
        assert!((1..64).contains(&s), "the value is exact in single precision");
        assert_eq!(mant & ((1 << s) - 1), 0, "the value is exact in single precision");
        sign | ((mant >> s) as u32)
    }

    /// `0x008835B0(x, y)`, cdecl, x87: the result is `x` when `y < x`, else `y` (equal and unordered give `y`). The captures
    /// are `eax` and `st0`. `eax` is not compared: it holds a scratch stack address of the exe (the float result is in
    /// `st0`). The port's [`larger`] is compared on every row.
    #[test]
    fn fn_008835b0_larger_of_x_and_y_is_x_only_when_y_is_below_it() {
        let v = load(include_str!("../../tests/fn_vectors/008835b0.vec"), "0x008835b0");
        let ok = returned(&v);
        assert_eq!(ok.len(), 99);
        for c in ok {
            let (x, y) = (c.input_f32(0), c.input_f32(1));
            let exe = st0_f32_bits(&c.outputs[1]);
            assert!(same_float(exe, larger(x, y).to_bits(), signalling_nan_row(c)), "x {x:?} y {y:?}: exe {exe:#010x}");
        }
    }

    /// `0x008835E0(x, y)`, cdecl, x87: the result is `x` when `y > x`, else `y` (equal and unordered give `y`). The
    /// captures are as for [`fn_008835b0_larger_of_x_and_y_is_x_only_when_y_is_below_it`].
    #[test]
    fn fn_008835e0_smaller_of_x_and_y_is_x_only_when_y_is_above_it() {
        let v = load(include_str!("../../tests/fn_vectors/008835e0.vec"), "0x008835e0");
        let ok = returned(&v);
        assert_eq!(ok.len(), 99);
        for c in ok {
            let (x, y) = (c.input_f32(0), c.input_f32(1));
            let exe = st0_f32_bits(&c.outputs[1]);
            assert!(same_float(exe, smaller(x, y).to_bits(), signalling_nan_row(c)), "x {x:?} y {y:?}: exe {exe:#010x}");
        }
    }

    /// `0x008D4C90(extents, entity)`, fastcall: the depth is `e · 0.2` when the least extent `e` is below 0.5, else 0.1,
    /// stored at the entity's `+0x48`; the other bytes of the entity are the exe's to leave. The captures are `eax` (the
    /// x87 status word `FNSTSW AX` leaves, not a result: not compared) and the entity buffer, compared whole with the
    /// port's [`penetration_depth`] stored at `+0x48`. The vectors reach both branches (checked below).
    #[test]
    fn fn_008d4c90_depth_is_point_two_of_the_least_extent_below_half_else_point_one() {
        let v = load(include_str!("../../tests/fn_vectors/008d4c90.vec"), "0x008d4c90");
        let ok = returned(&v);
        assert_eq!(ok.len(), 125);
        let (mut scaled, mut fixed) = (0usize, 0usize);
        for c in ok {
            let ext = lanes(&c.inputs[0], 0);
            let depth = penetration_depth(&ext);
            if depth.to_bits() == 0.1f32.to_bits() {
                fixed += 1;
            } else {
                scaled += 1;
            }
            let mut entity = c.inputs[1].clone();
            entity[0x48..0x4C].copy_from_slice(&depth.to_bits().to_le_bytes());
            assert_agree(&c.outputs[1], &entity, signalling_nan_row(c));
        }
        assert!(scaled > 0 && fixed > 0, "the vectors reach both branches");
    }

    /// `0x0041B040(owner, roots, enable)`, thiscall, `ret 4`: the owner-merge test. `ecx` is the owner (the flag byte at
    /// `+0x15`), `eax` the roots record (the root array at `+0x2C`, its count at `+0x30`), and the enable table is the
    /// stack argument (its words at `+4` and `+8`, the groups of HIER indexes 0..31 and 32..63). The spec's `roots` block
    /// holds `node0` and `node1` (its entries 0 and 1), each with its mass record `mass0` / `mass1`. The test builds the
    /// port's [`ModelPhysics`] of the first `count` of those roots (nodes with a mass record, in order) and runs the port's
    /// [`merges`] on it. The exe's `eax` is compared through its low byte, the `al` result; its upper bytes are the exe's
    /// leftovers. The vectors reach both answers (checked below).
    #[test]
    fn fn_0041b040_merges_the_owner_when_two_enabled_roots_have_mass() {
        let v = load(include_str!("../../tests/fn_vectors/0041b040.vec"), "0x0041b040");
        let ok = returned(&v);
        assert_eq!(ok.len(), 68);
        let (mut yes, mut no) = (0usize, 0usize);
        for c in ok {
            // The inputs in the spec's argument order: 0 the owner, 1 the roots record, 2 the enable table, 3 the roots
            // block, 4 and 5 node0 and node1, 6 and 7 mass0 and mass1.
            let count = word(&c.inputs[1], 0x30) as usize;
            let node_bytes = [&c.inputs[4], &c.inputs[5]];
            let mass_bytes = [&c.inputs[6], &c.inputs[7]];
            let mut nodes = Vec::new();
            let mut masses = Vec::new();
            for k in 0..count {
                masses.push(MassRecord {
                    inertia: [0.0; 9],
                    center_of_mass: [0.0; 3],
                    mass: f32::from_bits(word(mass_bytes[k], 0x34)),
                    word38: 0.0,
                    friction: 0.0,
                    word40: 0.0,
                    angular_damping: 0.0,
                    linear_velocity: [0.0; 3],
                    angular_velocity: [0.0; 3],
                    flags: 0,
                    word64: 0,
                });
                nodes.push(Node {
                    translation: [0.0; 3],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    hash: 0,
                    hier_index: word(node_bytes[k], 0x24) as i32,
                    mass: Some(k),
                    shape: None,
                    joint: None,
                    parent: None,
                    first_child: None,
                    next_sibling: None,
                });
            }
            let header = mercs2_formats::phy2_wrapper::Phy2Header {
                word00: 0,
                name_hash: 0,
                node_count: count as u32,
                mass_count: count as u32,
                shape_count: 0,
                joint_count: 0,
                words18: [0; 2],
                packfile_size: 0,
                words24: [0; 3],
            };
            let model = ModelPhysics {
                records: Phy2Records { header, nodes, masses, shapes: Vec::new(), joints: Vec::new(), records_start: 0, trailer_len: 0 },
                shapes: Vec::new(),
            };
            let enable = &c.inputs[2];
            let args = BuildArgs {
                matrix: [0.0; 16],
                layer_record: [None; 8],
                quality: 0,
                extra_shape: None,
                subsystem_bits: 0,
                owner_merges: c.inputs[0][0x15] != 0,
                enable: EnableBits { words: vec![word(enable, 4), word(enable, 8)] },
                quality_promotion: false,
                layer_global: 0,
                stabilized: false,
                two_pass: false,
            };
            let port = merges(&model, &args).expect("merges on the model of the vectors");
            assert_eq!(c.outputs[0][0], u8::from(port), "owner {:#04x}, count {count}: the exe's answer is the port's", c.inputs[0][0x15]);
            if port {
                yes += 1;
            } else {
                no += 1;
            }
        }
        assert!(yes > 0 && no > 0, "the vectors reach both answers");
    }

    /// `0x0041B9F0(body)`, cdecl, `eax` = the body: the attachment test. The body's own layer (`+0x2C`, low five bits) 19
    /// answers 1 at once; else a null child at `+0x10` answers 0. The vectors cover those two answers (layer 19 and 51,
    /// which masks to 19; and layer 0 and 18 with the child null). The walk over a list child (the global state chain and
    /// the list's vtable calls) is not in the vectors, and the port's list branch is not checked here. The captures are
    /// `eax`, of which the low byte is the answer (`al`).
    #[test]
    fn fn_0041b9f0_attachment_layer_is_the_body_layer_19_masked() {
        let v = load(include_str!("../../tests/fn_vectors/0041b9f0.vec"), "0x0041b9f0");
        let ok = returned(&v);
        assert_eq!(ok.len(), 4);
        let (mut yes, mut no) = (0usize, 0usize);
        for c in ok {
            let layer = word(&c.inputs[0], 0x2C);
            let body = BuiltBody {
                node: 0,
                shape: None,
                collision_filter_info: layer,
                quality_type: 0,
                allowed_penetration_depth: 0.0,
                body: RigidBody::new(
                    Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0),
                    Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 0.0, restitution: 0.0 },
                    0,
                    0,
                ),
                link_shape: None,
            };
            let port = has_attachment_layer(&body);
            assert_eq!(c.outputs[0][0], u8::from(port), "layer {layer:#x}: the exe's answer is the port's");
            if port {
                yes += 1;
            } else {
                no += 1;
            }
        }
        assert!(yes > 0 && no > 0, "the vectors reach both answers");
    }

    /// `0x0041B490(node, box, parent, enable)`, cdecl, void: the tree box. For a node with a shape record whose HIER bit is
    /// enabled, the shape's getAabb (the box shape's, vtable `0xB56F44`, run from the image) widens the box by the node's
    /// local transform; then the children are walked. The vectors hold a root with and without a shape and its enable bit,
    /// a child walked with no shape, the box's initial values, and a rotated and a translated node. The port's
    /// [`ModelPhysics::tree_box`] is run on the model those inputs describe. The shape block's vtable word (`+0x00`) is the
    /// spec's 0xB56F44; the port's box has no vtable word, so the test asserts it and does not compare it. The parent matrix
    /// is read only by the world-matrix multiply for the children, not by the box, and is not compared.
    #[test]
    fn fn_0041b490_widens_the_box_by_the_node_shapes_and_walks_the_children() {
        let v = load(include_str!("../../tests/fn_vectors/0041b490.vec"), "0x0041b490");
        let ok = returned(&v);
        assert_eq!(ok.len(), 9);
        let (mut widened, mut kept) = (0usize, 0usize);
        for c in ok {
            // The inputs in the spec's order: 0 the node, 1 the box, 2 the parent matrix, 3 the enable table, 4 the shape
            // record, 5 the shape, 6 the child.
            let (node_b, box_in, enable_b, shape_b, child_b) = (&c.inputs[0], &c.inputs[1], &c.inputs[3], &c.inputs[5], &c.inputs[6]);
            assert_eq!(word(shape_b, 0), 0xB5_6F44, "the spec's shape object is the box shape at 0xB56F44");
            let translation = |b: &[u8]| [f32::from_bits(word(b, 4)), f32::from_bits(word(b, 8)), f32::from_bits(word(b, 12))];
            let root = Node {
                translation: translation(node_b),
                rotation: lanes(node_b, 0x10),
                hash: 0,
                hier_index: word(node_b, 0x24) as i32,
                mass: None,
                shape: (word(node_b, 0x2C) != 0).then_some(0),
                joint: None,
                parent: None,
                first_child: Some(1),
                next_sibling: None,
            };
            let child = Node {
                translation: translation(child_b),
                rotation: lanes(child_b, 0x10),
                hash: 0,
                hier_index: word(child_b, 0x24) as i32,
                mass: None,
                shape: None,
                joint: None,
                parent: None,
                first_child: None,
                next_sibling: None,
            };
            let shape_record = mercs2_formats::phy2_wrapper::ShapeRecord { words: [0; 25], materials: Vec::new() };
            let box_shape = BoxShape { radius: f32::from_bits(word(shape_b, 0x10)), half_extents: lanes(shape_b, 0x20) };
            let model = ModelPhysics {
                records: Phy2Records {
                    header: mercs2_formats::phy2_wrapper::Phy2Header {
                        word00: 0,
                        name_hash: 0,
                        node_count: 2,
                        mass_count: 0,
                        shape_count: 1,
                        joint_count: 0,
                        words18: [0; 2],
                        packfile_size: 0,
                        words24: [0; 3],
                    },
                    nodes: vec![root, child],
                    masses: Vec::new(),
                    shapes: vec![shape_record],
                    joints: Vec::new(),
                    records_start: 0,
                    trailer_len: 0,
                },
                shapes: vec![BodyShape::Convex(Convex::Box(box_shape))],
            };
            let enable = EnableBits { words: vec![word(enable_b, 4), word(enable_b, 8)] };
            let mut b: [f32; 6] = core::array::from_fn(|k| f32::from_bits(word(box_in, 4 * k)));
            model.tree_box(0, &enable, &mut b).expect("the tree box of the model of the vectors");
            let mut port = box_in.clone();
            for (k, lane) in b.iter().enumerate() {
                port[4 * k..4 * k + 4].copy_from_slice(&lane.to_bits().to_le_bytes());
            }
            assert_agree(&c.outputs[0], &port, signalling_nan_row(c));
            if port != *box_in {
                widened += 1;
            } else {
                kept += 1;
            }
        }
        assert!(widened > 0 && kept > 0, "the vectors reach a widened box and an unchanged one");
    }

    /// `0x0041B490` over the second spec (`tests/fn_vectors/0041b490_tree.yaml`): a root, its first child, that child's
    /// first child (the grandchild) and the child's next sibling, each with a shape record of its own or none, and a
    /// parent matrix that varies. The inputs in the spec's order: 0 the node, 1 the box, 2 the parent matrix, 3 the enable
    /// table, then the heap objects `shape_record`, `shape`, `child`, `crec`, `cshape`, `grand`, `grec`, `gshape`, `sib`,
    /// `srec`, `sshape` (4 to 14); an object the case passed as null reads as no bytes. The port's
    /// [`ModelPhysics::tree_box`] runs on the model those inputs describe and its box is compared with the exe's, all six
    /// lanes. The parent matrix is an input of the exe the port has no counterpart for: the vectors vary it and the exe's
    /// box must not change, which the test checks by comparing the cases that differ only in it.
    #[test]
    fn fn_0041b490_walks_shaped_children_grandchildren_and_siblings() {
        let v = load(include_str!("../../tests/fn_vectors/0041b490_tree.vec"), "0x0041b490");
        let ok = returned(&v);
        assert_eq!(ok.len(), 11);
        let translation = |b: &[u8]| [f32::from_bits(word(b, 4)), f32::from_bits(word(b, 8)), f32::from_bits(word(b, 12))];
        let node_of = |b: &[u8], shape: Option<usize>| Node {
            translation: translation(b),
            rotation: lanes(b, 0x10),
            hash: 0,
            hier_index: word(b, 0x24) as i32,
            mass: None,
            shape,
            joint: None,
            parent: None,
            first_child: None,
            next_sibling: None,
        };
        let shape_of = |b: &[u8]| BodyShape::Convex(Convex::Box(BoxShape { radius: f32::from_bits(word(b, 0x10)), half_extents: lanes(b, 0x20) }));
        let mut boxes = Vec::new();
        for c in ok {
            let i = &c.inputs;
            let (mut nodes, mut shapes, mut records) = (Vec::new(), Vec::new(), Vec::new());
            // (the node's bytes, its record's bytes, the shape's bytes) for the root, child, grandchild and sibling
            let objects = [(&i[0], &i[4], &i[5]), (&i[6], &i[7], &i[8]), (&i[9], &i[10], &i[11]), (&i[12], &i[13], &i[14])];
            for (k, (node_b, rec_b, shape_b)) in objects.iter().enumerate() {
                if node_b.is_empty() {
                    continue;
                }
                let shape = if rec_b.is_empty() {
                    None
                } else {
                    assert_eq!(word(shape_b, 0), 0xB5_6F44, "the spec's shape object is the box shape at 0xB56F44");
                    let mut words = [0u32; 25];
                    words[24] = shapes.len() as u32;
                    records.push(mercs2_formats::phy2_wrapper::ShapeRecord { words, materials: Vec::new() });
                    shapes.push(shape_of(shape_b));
                    Some(records.len() - 1)
                };
                nodes.push((k, node_of(node_b, shape)));
            }
            let at = |k: usize| nodes.iter().position(|(j, _)| *j == k);
            let (child, grand, sib) = (at(1), at(2), at(3));
            let mut list: Vec<Node> = nodes.iter().map(|(_, n)| n.clone()).collect();
            list[0].first_child = child;
            if let Some(ch) = child {
                list[ch].first_child = grand;
                list[ch].next_sibling = sib;
            }
            let model = ModelPhysics {
                records: Phy2Records {
                    header: mercs2_formats::phy2_wrapper::Phy2Header {
                        word00: 0,
                        name_hash: 0,
                        node_count: list.len() as u32,
                        mass_count: 0,
                        shape_count: records.len() as u32,
                        joint_count: 0,
                        words18: [0; 2],
                        packfile_size: 0,
                        words24: [0; 3],
                    },
                    nodes: list,
                    masses: Vec::new(),
                    shapes: records,
                    joints: Vec::new(),
                    records_start: 0,
                    trailer_len: 0,
                },
                shapes,
            };
            let enable = EnableBits { words: vec![word(&i[3], 4), word(&i[3], 8)] };
            let mut b: [f32; 6] = core::array::from_fn(|k| f32::from_bits(word(&i[1], 4 * k)));
            model.tree_box(0, &enable, &mut b).expect("the tree box of the model of the vectors");
            let mut port = i[1].clone();
            for (k, lane) in b.iter().enumerate() {
                port[4 * k..4 * k + 4].copy_from_slice(&lane.to_bits().to_le_bytes());
            }
            assert_agree(&c.outputs[0], &port, signalling_nan_row(c));
            boxes.push(c.outputs[0].clone());
        }
        // case 4 is the whole tree under the unit parent, case 5 the same tree under a scaled and translated parent: the
        // exe's boxes are the same, as the port (which has no parent matrix) gave for both
        assert_eq!(boxes[4], boxes[5], "the parent matrix does not reach the exe's box");
        assert_ne!(boxes[4], boxes[1], "the grandchild and the sibling widen the box");
    }
}
