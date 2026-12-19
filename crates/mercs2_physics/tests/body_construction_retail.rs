//! Retail gates of the body construction (`mercs2_physics::hkp::body`): bodies built from `vz.wad` models'
//! `PHY2` records against the bodies two captures hold, bit for bit.
//!
//! - `20261103_new-game-first-mission-start.dmp`: the Speed Boat (`0x1EBB8000`, model `0xB1EB099F`) and the
//!   terrain cell under it (`0x1EC16A00`, model `0x80EA11C2` in block `c30829_P000_Q3`).
//! - `20261021_chris-jacobs-flying-winch.dmp`: a static (`0x1D2A8400`, model `0x1CFDCEC5`), a dynamic prop
//!   (`0x1D2A1000`, model `0x6EC17D1D`), the boat-class vehicle `0x1DF9D000` (model `0xFB89A3B1`) and a car
//!   (`0x1E560000`, model `0x7E013B43`).
//!
//! The models and the owners' inputs are `construction`'s; the CreatePhysics mass is the one the body's
//! inverse mass gives.
//!
//! What the captures hold that construction does not set, and so is not gated: positions and rotations
//! (the entity matrices at creation are not in the captures; construction gets the identity, the terrain
//! its cell origin), the boat listener's process delay 0, the props' friction 1.0 and maxLinearVelocity
//! 57.41 and the car's inertia, centre of mass and friction (later setters, `body_construction.md` §3).
//! The boats' centre of mass and object radius are the boat hull setup's (`FUN_00446930` step 4), gated
//! after it.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails if it is absent.

mod construction;

use construction::{bits, first_mission_boat, first_mission_terrain, groups, model, open_wad, record_args, vehicle_args};
use mercs2_formats::sges::decompress_block;
use mercs2_formats::ucfx::{extract_chunk_body, walk_decompressed_block};
use mercs2_physics::hkp::body::{build_bodies, create_physics, BodyList, BodyShape, BuiltBody, ModelPhysics, SystemGroups};
use mercs2_physics::hkp::shape::Convex;

/// One list child as the capture holds it: the hull's numVertices (`+0x4C`) or the MOPP code's byte count
/// (`hkpMoppCode +0x24`), the hull's aabbHalfExtents (`+0x20`) and aabbCenter (`+0x30`) (zero for a MOPP),
/// the child's collisionFilterInfo (childInfo `+4`).
type Child = (u32, [u32; 4], [u32; 4], u32);

/// The body fields gated.
struct Want {
    /// `+0x2C`.
    filter: u32,
    /// `+0x2A`.
    quality: u16,
    /// `+0xD8` motion type.
    motion_type: u8,
    /// `+0x190` inertiaAndMassInv.
    inertia_mass_inv: [u32; 4],
    /// `+0x58`.
    penetration: u32,
    /// `+0x84`, `+0x88`.
    friction: Option<u32>,
    /// `+0x184`, `+0x188`.
    angular_damping: u32,
    /// `+0x18C`, `+0x18D`, `+0x18E`.
    max_linear: Option<u8>,
    max_angular: u8,
    deactivation_class: u8,
}

/// The child as the capture lists it.
fn child_of(shape: &BodyShape) -> (u32, [u32; 4], [u32; 4]) {
    match shape {
        BodyShape::Convex(Convex::Vertices(h)) => (h.num_vertices as u32, h.aabb_half_extents.map(f32::to_bits), h.aabb_center.map(f32::to_bits)),
        BodyShape::Mopp(m) => (m.code.len() as u32, [0; 4], [0; 4]),
        other => panic!("child of shape type {}", other.shape_type()),
    }
}

fn the_list(b: &BuiltBody) -> &BodyList {
    match &b.shape {
        Some(BodyShape::List(l)) => l,
        other => panic!("the body's shape is not a list: {other:?}"),
    }
}

fn check_list(b: &BuiltBody, children: &[Child], he: [u32; 4], c: [u32; 4]) {
    let l = the_list(b);
    let got: Vec<Child> = l.children.iter().map(|ch| {
        let (n, h, cc) = child_of(&ch.shape);
        (n, h, cc, ch.collision_filter_info)
    }).collect();
    assert_eq!(got, children);
    assert_eq!((l.aabb_half_extents.map(f32::to_bits), l.aabb_center.map(f32::to_bits)), (he, c), "the list's aabbHalfExtents and aabbCenter");
    assert_eq!(l.enabled_children, [u32::MAX; 8]);
}

fn check_body(b: &BuiltBody, w: &Want) {
    let m = &b.body.motion;
    assert_eq!(b.collision_filter_info, w.filter, "collisionFilterInfo");
    assert_eq!(b.quality_type, w.quality, "objectQualityType");
    assert_eq!(m.motion_type, w.motion_type, "motion type");
    assert_eq!(m.inertia_and_mass_inv.map(f32::to_bits), w.inertia_mass_inv, "inertiaAndMassInv");
    assert_eq!(b.allowed_penetration_depth.to_bits(), w.penetration, "allowedPenetrationDepth");
    if let Some(f) = w.friction {
        assert_eq!(b.body.material.friction.to_bits(), f, "friction");
    }
    assert_eq!(b.body.material.restitution.to_bits(), 0, "restitution");
    assert_eq!(b.body.material.response_type, 1, "responseType");
    assert_eq!((m.linear_damping.to_bits(), m.angular_damping.to_bits()), (0, w.angular_damping), "damping");
    if let Some(l) = w.max_linear {
        assert_eq!(m.max_linear_velocity, l, "maxLinearVelocity");
    }
    assert_eq!(m.max_angular_velocity, w.max_angular, "maxAngularVelocity");
    assert_eq!(m.deactivation_class, w.deactivation_class, "deactivationClass");
}

/// The boat hull setup's centre of mass (`FUN_00446930` 0x446939–0x446BC3, SSE): the shape's getAabb(identity
/// `0xBF65A0`, 0) and com = offset + f32(f32(max + min)·0.5) per axis with the boat's CenterOfMassOffset 0
/// (`boat/float_spec.md` §B), w 0; then hkpRigidBody::setCenterOfMassLocal `0x8D5290`.
fn boat_hull_setup(b: &mut BuiltBody) {
    let ident = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    let a = b.shape.as_ref().expect("the boat has a shape").get_aabb(&ident, 0.0).expect("getAabb");
    let com = [0.0 + (a.max[0] + a.min[0]) * 0.5, 0.0 + (a.max[1] + a.min[1]) * 0.5, 0.0 + (a.max[2] + a.min[2]) * 0.5, 0.0];
    b.set_center_of_mass_local(com).expect("setCenterOfMassLocal");
}

/// Capture `20261103_new-game-first-mission-start`, body `0x1EBB8000` and its list `0x1EB93480`: children
/// `0x1ED44E00 + 0x10·k` (shapes `0x296676E0` … for the hulls, `0x296675E0` the MOPP with code
/// `0x29667620`), half extents `+0x30`, centre `+0x40`.
const BOAT_CHILDREN: [Child; 13] = [
    (8, [0x3E5DC65C, 0x3ED85F5A, 0x3F393672, 0x00000000], [0x3F614413, 0x3FB7320A, 0xC0850443, 0x00000000], 0x00B7001D),
    (10, [0x3F405415, 0x3D368F00, 0x3E4FFCD0, 0x00000000], [0x00000000, 0x3FEB7892, 0xC097C5DE, 0x00000000], 0x00B7001D),
    (6, [0x3DCBE098, 0x3E1D7ADC, 0x3FAEC2FC, 0x00000000], [0xBF754E33, 0x3F9B1D68, 0xBFFE28A6, 0x00000000], 0x00B7001D),
    (12, [0x3F2F941D, 0x3E05CE7C, 0x3E465D8C, 0x00000000], [0x00000000, 0x3F98D6AA, 0xBF4D778E, 0x00000000], 0x00B7001D),
    (22, [0x3F87E03D, 0x3EFC95DC, 0x3F895666, 0x00000000], [0x00000000, 0xBC402480, 0xC00F5E93, 0x00000000], 0x00B7001D),
    (24, [0x3EA0D5DF, 0x3EFAA0A7, 0x3F8904AA, 0x00000000], [0xBF809615, 0x3F04F39C, 0xC00EEE7F, 0x00000000], 0x00B7001D),
    (25, [0x3EA0D5D8, 0x3EFAA0A2, 0x3F890486, 0x00000000], [0x3F809614, 0x3F04F39D, 0xC00EEE6C, 0x00000000], 0x00B7001D),
    (51, [0x3FA7A6AA, 0x3F442294, 0x3F17241E, 0x00000000], [0xB6CA0000, 0x3E788570, 0xBF5AC606, 0x00000000], 0x00B7001D),
    (60, [0x3FA9E090, 0x3F3B63FE, 0x3FAC449A, 0x00000000], [0x34400000, 0x3E8DBFD9, 0xC090853E, 0x00000000], 0x00B7001D),
    (8, [0x3E5859A6, 0x3ED85F5A, 0x3F393672, 0x00000000], [0xBF629F40, 0x3FB7320A, 0xC0850443, 0x00000000], 0x00B7001D),
    (107, [0x3FA6C71C, 0x3F397322, 0x404C2A62, 0x00000000], [0x39A75800, 0x3E499C2C, 0x403B3E24, 0x00000000], 0x00B7001D),
    (127, [0x3FAA0E88, 0x3FAD5A89, 0x40C48D6C, 0x00000000], [0xB3800000, 0x3F53A036, 0xBCD92080, 0x00000000], 0x00B7001C),
    (15, [0; 4], [0; 4], 0x00B7001D),
];
const BOAT_HALF_EXTENTS: [u32; 4] = [0x3FB074EE, 0x3FB3C0EF, 0x40C62706, 0x3D4CCCCD];
const BOAT_CENTER: [u32; 4] = [0x00000000, 0x3F53A036, 0xBCD92000, 0x00000000];
/// Body `0x1EBB8000` `+0x160` comLocal and `+0x180` objectRadius.
const BOAT_COM_LOCAL: [u32; 4] = [0x00000000, 0x3F53A036, 0xBCD92000, 0x00000000];
const BOAT_OBJECT_RADIUS: u32 = 0x40CFEB04;

/// The Speed Boat as CreatePhysics builds it (`construction::first_mission_boat`).
#[test]
fn the_first_mission_speed_boat_is_built_as_the_capture_holds_it() {
    let (mut f, arch) = open_wad();
    let (m, mut bodies, slots, counter) = first_mission_boat(&mut f, &arch);
    assert_eq!((slots, counter), (groups(183, 184), 184));
    assert_eq!(bodies.len(), 1, "one body: K3's");
    let b = &mut bodies[0];
    assert_eq!(m.records.nodes[b.node].hier_index, 3);
    check_list(b, &BOAT_CHILDREN, BOAT_HALF_EXTENTS, BOAT_CENTER);
    check_body(b, &Want {
        filter: 0x00B7_0000,
        quality: 3,
        motion_type: 4,
        inertia_mass_inv: [0x376F39A3, 0x376C107F, 0x394AF837, 0x3903126F],
        penetration: 0x3DCC_CCCD,
        friction: Some(0x3E99_999A),
        angular_damping: 0x3F4C_CCCD,
        max_linear: Some(0x79),
        max_angular: 0x51,
        deactivation_class: 2,
    });
    boat_hull_setup(b);
    assert_eq!(b.body.motion.com_local.map(f32::to_bits), BOAT_COM_LOCAL, "comLocal after the hull setup");
    assert_eq!(b.body.motion.object_radius.to_bits(), BOAT_OBJECT_RADIUS, "objectRadius after the hull setup");
}

/// The capture's hull children 0–11 of the boat's list `0x1EB93480` (shape `+0x50` planeEquations,
/// `+0x54` count; member 4 of the reflection table `0xB6C690`): per child the plane count and the FNV-1a
/// 64 of its plane words in order, read from `20261103_new-game-first-mission-start` by the notes repo's
/// `havok_contact/n12_world_raycast/gates/boat_planes.py` (the counts are README §1.3's).
const BOAT_PLANES: [(usize, u64); 12] = [
    (11, 0x1472_213C_3845_9A60),
    (13, 0x2D0F_2991_3BB6_0E60),
    (5, 0x879E_B9B0_166D_DC28),
    (12, 0xC18C_DBA1_F2A6_8FF4),
    (13, 0x50AB_8BAE_8189_0473),
    (15, 0xC3EB_33F1_E2D9_811C),
    (15, 0x6C23_333C_B280_555B),
    (34, 0xBA6F_80E8_9DE9_E07A),
    (37, 0x160F_5910_4986_C652),
    (11, 0x9364_FBCA_A59F_A786),
    (72, 0x426E_8463_FEB3_1EE1),
    (90, 0xDA8B_F479_F22B_DDCD),
];

/// The Speed Boat's hulls carry the plane equations the capture holds, word for word: the packfile's
/// planeEquations (`+80` local fixup, count `+84`), which the hull castRay `0x8BB7F0` reads.
#[test]
fn the_first_mission_speed_boat_hulls_carry_the_captured_planes() {
    let (mut f, arch) = open_wad();
    let (_, bodies, _, _) = first_mission_boat(&mut f, &arch);
    let l = the_list(&bodies[0]);
    let fnv = |words: &[[f32; 4]]| words.iter().flat_map(|p| p.iter().flat_map(|w| w.to_bits().to_le_bytes())).fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3));
    for (k, &(count, hash)) in BOAT_PLANES.iter().enumerate() {
        let BodyShape::Convex(Convex::Vertices(h)) = &l.children[k].shape else { panic!("child {k} is not a hull") };
        assert_eq!((h.plane_equations.len(), fnv(&h.plane_equations)), (count, hash), "child {k}: plane count and words");
    }
}

/// The terrain cell body `0x1EC16A00` (`construction::first_mission_terrain`).
#[test]
fn the_first_mission_terrain_cell_is_built_as_the_capture_holds_it() {
    let (mut f, arch) = open_wad();
    let bodies = first_mission_terrain(&mut f, &arch);
    assert_eq!(bodies.len(), 1);
    let b = &bodies[0];
    check_list(b, &[(51631, [0; 4], [0; 4], 0x0005_0001)], [0x4347FFFF, 0x42465E2B, 0x4347FFFF, 0x00000000], [0x00000000, 0xC2471563, 0x00000000, 0x00000000]);
    check_body(b, &Want {
        filter: 0x0005_0001,
        quality: 1,
        motion_type: 7,
        inertia_mass_inv: [0; 4],
        penetration: 0x7F7F_FFEE,
        friction: Some(0x3F80_0000),
        angular_damping: 0x3F4C_CCCD,
        max_linear: Some(0x79),
        max_angular: 0x51,
        deactivation_class: 1,
    });
    // +0x180 objectRadius, +0x110 the motion's translation (+0x40) and +0xE0 rotation (identity).
    assert_eq!(b.body.motion.object_radius.to_bits(), 0x43A8_76D0, "objectRadius");
    assert_eq!(b.body.motion.translation.map(f32::to_bits), [0xC4E1_0000, 0, 0x4509_8000, 0]);
    assert_eq!(b.body.motion.rotation.map(|c| c.map(f32::to_bits)), [[0x3F80_0000, 0, 0, 0], [0, 0x3F80_0000, 0, 0], [0, 0, 0x3F80_0000, 0]]);
}

/// The fixed static `0x1D2A8400` of capture `20261021_chris-jacobs-flying-winch`: owner `0x1E1DCA40`
/// (vtable `0xBA9368`, one link), bitset word 0 = 0xFFFFF807, groups 0x1E37, 0x1E38, the statics' record
/// (their build slot `0x435E30`'s, index 3) and quality 3 (`0x435F02`), which a fixed body's cinfo makes 1;
/// one root (K 2) whose body is a bare hull, layer 3. (A static owner with a layer-19 body, such as
/// `0x1DF2FD20` of model `0x6C2E7291`, stops at the not-ported attachment `0x41B670`.)
#[test]
fn a_flying_winch_static_is_built_as_the_capture_holds_it() {
    let (mut f, arch) = open_wad();
    let m = model(&mut f, &arch, 0x1CFD_CEC5);
    let a = record_args(3, 3, bits(&[0xFFFF_F807]));
    let (bodies, _) = build_bodies(&m, &a, SystemGroups::Owner(groups(0x1E37, 0x1E38))).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(bodies.len(), 1);
    let b = &bodies[0];
    assert_eq!(m.records.nodes[b.node].hier_index, 2);
    match &b.shape {
        Some(s @ BodyShape::Convex(Convex::Vertices(_))) => assert_eq!(child_of(s), (33, [0x3FE4D59F, 0x3F973405, 0x3FD6CFB5, 0x00000000], [0x3DD9FF00, 0x3F9E1A8B, 0xBF841C89, 0x00000000])),
        other => panic!("the static's shape: {other:?}"),
    }
    check_body(b, &Want {
        filter: 0x1E37_0003,
        quality: 1,
        motion_type: 7,
        inertia_mass_inv: [0; 4],
        penetration: 0x7F7F_FFEE,
        friction: Some(0x3E99_999A),
        angular_damping: 0x3F4C_CCCD,
        max_linear: Some(0x79),
        max_angular: 0x51,
        deactivation_class: 1,
    });
    assert_eq!(b.body.motion.object_radius.to_bits(), 0x408D_7346, "objectRadius");
}

/// The dynamic prop `0x1D2A1000` (owner `0x1C852260`, vtable `0xBA9C28`): bitset word 0 = 0xFFFFF883,
/// groups 0x1FB9, 0x1FBA, the props' second record (their build slot `0x43CCD0`'s index 2, which puts the
/// body on layer 18 from `+0x08`), quality 3, mass 200 (`+0x19C` = 0.005); a sphere motion on a bare hull.
/// Its friction 1.0 and maxLinearVelocity 57.41 are later setters'.
#[test]
fn a_flying_winch_prop_is_built_as_the_capture_holds_it() {
    let (mut f, arch) = open_wad();
    let m = model(&mut f, &arch, 0x6EC1_7D1D);
    let a = record_args(2, 3, bits(&[0xFFFF_F883]));
    let (bodies, _) = create_physics(&m, &a, SystemGroups::Owner(groups(0x1FB9, 0x1FBA)), 200.0).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(bodies.len(), 1);
    let b = &bodies[0];
    assert_eq!(b.node, 1);
    match &b.shape {
        Some(s @ BodyShape::Convex(Convex::Vertices(_))) => assert_eq!(child_of(s), (19, [0x3F2D598A, 0x3F4A4E60, 0x3F4917D0, 0x00000000], [0xBB02C900, 0x3EFB0328, 0xBA08E600, 0x00000000])),
        other => panic!("the prop's shape: {other:?}"),
    }
    check_body(b, &Want {
        filter: 0x1FB9_0012,
        quality: 3,
        motion_type: 2,
        inertia_mass_inv: [0x3CB89368, 0x3CB89368, 0x3CB89368, 0x3BA3D70A],
        penetration: 0x3DCC_CCCD,
        friction: None,
        angular_damping: 0x3F4C_CCCD,
        max_linear: None,
        max_angular: 0x51,
        deactivation_class: 2,
    });
    assert_eq!(b.body.motion.com_local.map(f32::to_bits), [0; 4], "comLocal");
    assert_eq!(b.body.motion.object_radius.to_bits(), 0x3FF0_B588, "objectRadius");
}

/// The boat-class vehicle `0x1DF9D000` (owner `0x1CBAE780`, vtable `0xBA9200`): bitset word 0 = 0xC1FFFFE7
/// (child 0's node disabled: layer 24), groups 0x20BB, 0x20BC, the boat's record (its build slot
/// `0x435530`'s, index 4), quality 3, mass 8000.
#[test]
fn a_flying_winch_boat_is_built_as_the_capture_holds_it() {
    let (mut f, arch) = open_wad();
    let m = model(&mut f, &arch, 0xFB89_A3B1);
    let a = vehicle_args(4, 3, bits(&[0xC1FF_FFE7]));
    let (mut bodies, _) = create_physics(&m, &a, SystemGroups::Owner(groups(0x20BB, 0x20BC)), 8000.0).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(bodies.len(), 1);
    let b = &mut bodies[0];
    assert_eq!(b.node, 0);
    check_list(
        b,
        &[
            (98, [0x3FA6CB31, 0x3F817739, 0x40889728, 0x00000000], [0x3C8CA480, 0x3F0DD09C, 0xBFE865B8, 0x00000000], 0x20BB0018),
            (2515, [0; 4], [0; 4], 0x20BB001D),
            (177, [0x3FAA44FD, 0x3FC9313E, 0x40BEA9BA, 0x00000000], [0x00000000, 0x3DBCB2C8, 0x3E3211F0, 0x00000000], 0x20BB001C),
            (12, [0x3EC934AC, 0x3E4858C0, 0x3E400E08, 0x00000000], [0xB3000000, 0x3FACCC02, 0x401085EA, 0x00000000], 0x20BB0008),
            (12, [0x3D3F7A4F, 0x3D3F7A50, 0x3F86D4E4, 0x00000000], [0x3D35DD4D, 0x3FC22D80, 0x40374FA4, 0x00000000], 0x20BB0008),
        ],
        [0x3FE46962, 0x3FD1042E, 0x40C9C906, 0x3D4CCCCD],
        [0x00000000, 0x3DA5EA28, 0xBBFC6800, 0x00000000],
    );
    check_body(b, &Want {
        filter: 0x20BB_0000,
        quality: 3,
        motion_type: 4,
        inertia_mass_inv: [0x3789DF9C, 0x3789B8FD, 0x392574B6, 0x3903126F],
        penetration: 0x3DCC_CCCD,
        friction: Some(0x3E99_999A),
        angular_damping: 0x3F4C_CCCD,
        max_linear: Some(0x79),
        max_angular: 0x51,
        deactivation_class: 2,
    });
    boat_hull_setup(b);
    assert_eq!(b.body.motion.com_local.map(f32::to_bits), [0x00000000, 0x3DA5EA28, 0xBBFC6800, 0x00000000], "comLocal after the hull setup");
    assert_eq!(b.body.motion.object_radius.to_bits(), 0x40D8_1F1D, "objectRadius after the hull setup");
}

/// The convex radius every captured box carries (`+0x10`, 0.05).
const BOX_RADIUS: u32 = 0x3D4C_CCCD;
/// The halfExtents (`+0x20`) of the boxes `0x2947A4B0`, `0x29F974A0`, `0x21C56FC0`, `0x296AE920` of the
/// capture `20261021_chris-jacobs-flying-winch` (the `n5/shapes` gate tables).
const CAPTURED_BOX_HALF_EXTENTS: [[u32; 4]; 4] = [
    [0x4049E791, 0x3FC43F32, 0x3F9EA690, 0x3F9EA690],
    [0x3FCD9A8D, 0x3C8840DE, 0x3EB9948E, 0x3C8840DE],
    [0x3F0B293D, 0x412DF464, 0x3F0B293D, 0x3F0B293D],
    [0x403D0108, 0x3D9DEDF2, 0x3D04C059, 0x3D04C059],
];
/// The capsule `0x1CDE9B80` of the same capture: radius `+0x10`, vertexA `+0x20`, vertexB `+0x30`.
const CAPTURED_CAPSULE: (u32, [u32; 4], [u32; 4]) = (0x3CF5_C28F, [0, 0x3DB8_51EB, 0, 0x3CF5_C28F], [0, 0xBDB8_51EB, 0, 0x3CF5_C28F]);

/// Every `hkpBoxShape`, `hkpCapsuleShape` and `hkpSphereShape` a shape record of `vz.wad` names maps from the
/// packfile by the reflection layouts (`n5/shapes.md` §1: radius `+0x10`, the box's halfExtents `+0x20`, the
/// capsule's vertexA `+0x20` and vertexB `+0x30`): 724 boxes, 11 capsules and 2 spheres (the counts of the
/// `phy2_wrapper` census), every box of radius 0.05 with half extents above 0, the four captured boxes' half
/// extents found among them bit for bit, every capsule and sphere of a radius above 0, and every capsule's
/// vertexA.w and vertexB.w equal to its radius, as the captured capsule `0x1CDE9B80` carries them (that
/// capsule itself is not one of the PHY2 capsules). Prints how many boxes carry halfExtents.w =
/// min(x, y, z), what `0x8A8150` stores (whether packfile boxes pass through it is not determined).
#[test]
fn every_packfile_box_capsule_and_sphere_maps_by_the_reflection_layout() {
    let (mut f, arch) = open_wad();
    let (mut boxes, mut capsules, mut spheres) = (Vec::new(), Vec::new(), Vec::new());
    for block in 0..arch.indx.len() {
        let dec = decompress_block(&mut f, &arch.indx, block as u16).unwrap_or_else(|e| panic!("block {block}: {e}"));
        let (parsed, _) = walk_decompressed_block(&dec, "shapes");
        for (k, container) in parsed.containers.iter().enumerate() {
            let Some(body) = extract_chunk_body(container, b"PHY2") else { continue };
            let m = ModelPhysics::from_phy2(&body).unwrap_or_else(|e| panic!("block {block} container {k} (0x{:08X}): {e}", parsed.entries[k].name_hash));
            for rec in &m.records.shapes {
                match &m.shapes[rec.shape_index() as usize] {
                    BodyShape::Convex(Convex::Box(s)) => boxes.push(s.clone()),
                    BodyShape::Convex(Convex::Capsule(s)) => capsules.push(s.clone()),
                    BodyShape::Convex(Convex::Sphere(s)) => spheres.push(s.clone()),
                    _ => {}
                }
            }
        }
    }
    assert_eq!((boxes.len(), capsules.len(), spheres.len()), (724, 11, 2), "boxes, capsules, spheres");
    for b in &boxes {
        assert_eq!(b.radius.to_bits(), BOX_RADIUS, "box radius: {b:?}");
        assert!(b.half_extents[..3].iter().all(|&h| h > 0.0 && h.is_finite()), "box half extents: {b:?}");
    }
    for c in &capsules {
        assert!(c.radius > 0.0 && c.radius.is_finite(), "capsule radius: {c:?}");
    }
    for s in &spheres {
        assert!(s.radius > 0.0 && s.radius.is_finite(), "sphere radius: {s:?}");
    }
    for he in CAPTURED_BOX_HALF_EXTENTS {
        assert!(boxes.iter().any(|b| b.half_extents.map(f32::to_bits)[..3] == he[..3]), "no packfile box with the captured half extents {he:08X?}");
    }
    let (r, a, b) = CAPTURED_CAPSULE;
    for c in &capsules {
        assert_eq!((c.vertex_a[3].to_bits(), c.vertex_b[3].to_bits()), (c.radius.to_bits(), c.radius.to_bits()), "capsule vertex w lanes against its radius, as the captured 0x1CDE9B80 carries them: {c:?}");
    }
    assert!(!capsules.iter().any(|c| (c.radius.to_bits(), c.vertex_a.map(f32::to_bits), c.vertex_b.map(f32::to_bits)) == (r, a, b)), "the captured capsule 0x1CDE9B80 is one of the PHY2 capsules");
    let w_is_min = boxes.iter().filter(|b| b.half_extents[3].to_bits() == b.half_extents[0].min(b.half_extents[1]).min(b.half_extents[2]).to_bits()).count();
    println!("[shapes] {} boxes, {w_is_min} with halfExtents.w = min(x, y, z); capsules {:?}; spheres {:?}", boxes.len(), capsules, spheres);
}

/// The car `0x1E560000` (owner `0x1CC09260`, vtable `0xBA94A0`): bitset word 0 = 0xE06FFFFF, groups 0x20C1,
/// 0x20C2, the cars' record (their build slot `0x436CC0`'s, index 0), quality 3. Its inertia, centre of mass and friction are later
/// setters' (`FUN_004436B0`), so the gate is the shape, the filter infos, quality, penetration and limits.
#[test]
fn a_flying_winch_car_is_built_as_the_capture_holds_it() {
    let (mut f, arch) = open_wad();
    let m = model(&mut f, &arch, 0x7E01_3B43);
    let a = vehicle_args(0, 3, bits(&[0xE06F_FFFF]));
    let (bodies, _) = build_bodies(&m, &a, SystemGroups::Owner(groups(0x20C1, 0x20C2))).unwrap_or_else(|e| panic!("{e}"));
    let b = bodies.first().expect("the car's first body");
    let fi = 0x20C1_0008;
    check_list(
        b,
        &[
            (8, [0x3EEB4CA0, 0x3ECA67A9, 0x3EEA2C7C, 0x00000000], [0xBBABD5E0, 0x3F8D7AEF, 0xC02D80CA, 0x00000000], fi),
            (8, [0x3D2F661C, 0x3EB45708, 0x3D2F5B20, 0x00000000], [0xBEDCD6E4, 0x3EBF7DC8, 0xC02D78BA, 0x00000000], fi),
            (8, [0x3D2F6620, 0x3EB45708, 0x3D2F5B20, 0x00000000], [0x3EDE501E, 0x3EBF7DC8, 0xC02D78BA, 0x00000000], fi),
            (8, [0x3F0A2A92, 0x3FA483E4, 0x3C857400, 0x00000000], [0xBF16F75E, 0x4041848C, 0xC14394FB, 0x00000000], fi),
            (8, [0x3F0A2A92, 0x3FA483E4, 0x3C857400, 0x00000000], [0x3F16F75E, 0x4041848C, 0xC14394FB, 0x00000000], fi),
            (8, [0x3D88C008, 0x3FBF2C28, 0x40D60985, 0x00000000], [0x3F9EF046, 0x4040BEF4, 0xC0ACA17B, 0x00000000], fi),
            (8, [0x3FA27828, 0x3FBCEA34, 0x3DF04D58, 0x00000000], [0xB4800000, 0x4041DFEE, 0x3FC171CA, 0x00000000], fi),
            (8, [0x3F899779, 0x3D6B49F0, 0x40D60985, 0x00000000], [0x00000000, 0x3FC9AC10, 0xC0ACA17B, 0x00000000], fi),
            (8, [0x3F899779, 0x3D6B49C0, 0x40D60985, 0x00000000], [0x00000000, 0x408E53F0, 0xC0ACA17B, 0x00000000], fi),
            (8, [0x3FA73573, 0x3EF4DBD0, 0x407CBAA9, 0x00000000], [0x00000000, 0x3F709C02, 0xC101EED9, 0x00000000], fi),
            (8, [0x3D88C008, 0x3FBF2C28, 0x40D60985, 0x00000000], [0xBF9EF046, 0x4040BEF4, 0xC0ACA17B, 0x00000000], fi),
        ],
        [0x3FADE2AD, 0x4012AB4C, 0x40DF8023, 0x3D4CCCCD],
        [0x00000000, 0x4010DCF0, 0xC0A9C8E1, 0x00000000],
    );
    assert_eq!(b.collision_filter_info, fi);
    assert_eq!(b.quality_type, 3);
    assert_eq!(b.body.motion.motion_type, 4);
    assert_eq!(b.allowed_penetration_depth.to_bits(), 0x3DCC_CCCD);
    assert_eq!((b.body.motion.max_linear_velocity, b.body.motion.max_angular_velocity, b.body.motion.deactivation_class), (0x79, 0x51, 2));
}

/// The winch hook of the copter drop's 6000 ms dump (`copter_winch_dump/1218_213453`): the cable build `0x4436B0`
/// builds model `0x42740E1B` with layer record {-1, -1, 0x1B, -1, ...} (`0x443AB7`), quality 4 (`0x443B03`) and all
/// 1024 bits set (`0x443AF3`). Its shape `0x1FD9D350` is a hull of radius 0.05 with 24 vertices at `0x1FD9D3B0`.
#[test]
fn the_winch_hook_is_built_as_the_capture_holds_it() {
    const BLOCKS: [[[u32; 4]; 3]; 6] = [
        [[0xBE4E336E, 0xBE37BB28, 0xBE11CE56, 0xBE11CE55], [0xBD845F2C, 0xBDEEED05, 0xBD845F1E, 0xBD845F1F], [0x33175342, 0x32E62803, 0xBE11CE51, 0x3E11CE55]],
        [[0xBE01EADC, 0xBE01EADC, 0xBDADFEEF, 0xBD761178], [0xBDEEED04, 0xBDEEED04, 0x3E30E2BF, 0x3E30E2C0], [0xBE01EAD7, 0x3E01EADC, 0x33186814, 0x3D761088]],
        [[0xBD761176, 0xB5DB99AB, 0xB5D56D43, 0xB42D8D14], [0x3E30E2BF, 0xBD845E6A, 0xBD845F2B, 0xBDEEED04], [0xBD76107B, 0x3E4E336A, 0xBE4E3399, 0x3E37BB25]],
        [[0xB34E7B1C, 0xB2039048, 0x32C4A8D4, 0x3D761084], [0x3E30E2BF, 0xBDEEED04, 0x3E30E2BD, 0x3E30E2BF], [0x3DADFEEE, 0xBE37BB25, 0xBDADFEEB, 0x3D76116D]],
        [[0x3D761088, 0x3DADFEEE, 0x3E01EADB, 0x3E01EADE], [0x3E30E2BF, 0x3E30E2BE, 0xBDEEED04, 0xBDEEED03], [0xBD76116F, 0xB2B1F272, 0xBE01EADB, 0x3E01EAD6]],
        [[0x3E11CE54, 0x3E11CE59, 0x3E37BB23, 0x3E4E3395], [0xBD845F36, 0xBD845F2F, 0xBDEEED04, 0xBD845E66], [0xBE11CE53, 0x3E11CE4E, 0x31A78427, 0xB2058BD1]],
    ];
    let (mut f, arch) = open_wad();
    let m = model(&mut f, &arch, 0x4274_0E1B);
    let a = construction::args([-1, -1, 0x1B, -1, -1, -1, -1, -1], 4, bits(&[]));
    let (bodies, _) = build_bodies(&m, &a, SystemGroups::Owner(groups(0, 0))).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(bodies.len(), 1);
    match &bodies[0].shape {
        Some(BodyShape::Convex(Convex::Vertices(h))) => {
            assert_eq!((h.radius.to_bits(), h.num_vertices), (0x3D4C_CCCD, 24));
            let got: Vec<[[u32; 4]; 3]> = h.rotated_vertices.iter().map(|b| b.map(|r| r.map(f32::to_bits))).collect();
            assert_eq!(got, BLOCKS);
        }
        other => panic!("the hook's shape: {other:?}"),
    }
    // The hook body `0x1EF15800` (`ws-release1/w4_hook_body.txt`): a sphere motion (so the build's motion type 2,
    // `0x8D50D0`, changes nothing), quality 4, the model's friction, the penetration and the limits.
    let b = &bodies[0];
    assert_eq!((b.body.motion.motion_type, b.quality_type), (2, 4));
    assert_eq!((b.body.material.friction.to_bits(), b.body.material.restitution.to_bits(), b.allowed_penetration_depth.to_bits()), (0x3E99_999A, 0, 0x3D9F_7FDD));
    assert_eq!((b.body.motion.max_linear_velocity, b.body.motion.max_angular_velocity, b.body.motion.deactivation_class), (0x79, 0x51, 2));
}
