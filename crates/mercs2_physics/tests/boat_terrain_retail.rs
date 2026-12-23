//! Retail gate of the narrowphase (`mercs2_physics::hkp::narrowphase`) on the opening boat against the
//! terrain cell under it, as the capture `20261103_new-game-first-mission-start.dmp` holds them: the
//! Speed Boat's body built from model `0xB1EB099F`'s PHY2 and the cell's from container `0x80EA11C2` of
//! block `c30829_P000_Q3` (the captured cell: its MOPP code and `WpMeshShape16` are gated against the
//! capture in `mercs2_formats/tests/collision_cell_retail.rs`), placed at the captured motion states.
//!
//! The list shapes, their children's filter infos, the bodies' filter infos and materials are
//! construction's (`mercs2_physics::hkp::body` with the inputs of `construction`, gated against the
//! captured lists `0x1EB93480` → `0x1ED44E00` and `0x1F14B520` → `0x1EC51D00` in
//! `body_construction_retail.rs`).
//!
//! What the capture proves for this pair, gated here: the entity record (`0x1EBB8030`) and the 13
//! child records (`0x1EBBCA00`) `FUN_008EF520` wrote, expansion bytes included; only child 11 passes the filter against the terrain; the MOPP query for it returns
//! no key; the child cache is 12 NULL entries and one convex-vs-MOPP entry for (11, 0); the contact
//! manager holds no point.
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails if it is absent.

mod construction;

use mercs2_formats::mopp::query_aabb;
use mercs2_physics::hkp::body::{BodyShape, BuiltBody};
use mercs2_physics::hkp::input::{CollisionInput, QualityInputs};
use mercs2_physics::hkp::aabb::{ChildAabb32, EntityAabb, Expansion};
use mercs2_physics::hkp::broadphase::Broadphase;
use mercs2_physics::hkp::narrowphase::{entry_bodies, GroupFilter};
use mercs2_physics::hkp::shape::{a_inverse_times_b, inverse, motion_transform, ChildShape, Convex, ListShape, RootShape};
use mercs2_physics::hkp::x87::{ld, st};
use mercs2_physics::hkp::{ContactPointCounter, HavokWorld, Motion, NoListener, RigidBody, World, ACTIVATE};

/// The captured filter's layer table (`0x1FFFF734`).
const LAYER_TABLE: [u32; 32] = [
    0xFFFFFFFF, 0x1EB5B36D, 0x14F5B36F, 0x1CF5B36F, 0x18800001, 0x14F5B36F, 0x1CF5B36F, 0x18800001,
    0x2EFDBF6F, 0x2EFDBF6F, 0x10A00301, 0x0EBDBB01, 0x24F5BB6F, 0x1CF5BB6F, 0x08800001, 0x24F5BB6F,
    0x1CF5BB6F, 0x08800001, 0x28F5BB6F, 0x00E00B01, 0x28C5BB6F, 0x2AEDBF6F, 0x02BDB36D, 0xFEFFFFFF,
    0x00000001, 0x28E00B03, 0x0081BB6F, 0x22B76BDB, 0x108124FF, 0x0AB49301, 0x00800001, 0x00800001,
];

/// The boat's motion state `0x1EBB80E0`: transform (+0x00 rotation columns, +0x30 translation), swept
/// transform com0 (+0x40), com1 (+0x50), rot0 (+0x60), rot1 (+0x70), comLocal (+0x80), deltaAngle
/// (+0x90), objectRadius (+0xA0); inertiaAndMassInv (entity `+0x190`), velocities (`+0x1A0`, `+0x1B0`).
const BOAT_ROTATION: [[u32; 4]; 3] = [[0x3F465968, 0x3C2B775D, 0xBF21D276, 0], [0xBC19BDF5, 0x3F7FFC47, 0x3BA597A8, 0], [0x3F21D392, 0x3B04212C, 0x3F465CF6, 0]];
const BOAT_TRANSLATION: [u32; 4] = [0xC4D7DEED, 0xC2116D8A, 0x45014CA7, 0x4270C674];
const BOAT_COM0: [u32; 4] = [0xC4D7DFB6, 0xC20E21D0, 0x45014C64, 0x4263B9B8];
const BOAT_COM1: [u32; 4] = [0xC4D7DFB6, 0xC20E1F23, 0x45014C64, 0x4270C674];
const BOAT_ROT0: [u32; 4] = [0x3A6448EF, 0x3EABCA60, 0x3B89ED06, 0x3F71283E];
const BOAT_ROT1: [u32; 4] = [0x3A534E96, 0x3EABC8D4, 0x3BAC9CC2, 0x3F71282C];
const BOAT_COM_LOCAL: [u32; 4] = [0x00000000, 0x3F53A036, 0xBCD92000, 0x00000000];
const BOAT_DELTA_ANGLE: [u32; 4] = [0x3A1A4088, 0xB7C8AF92, 0x3B058C85, 0x3B0B0391];
const BOAT_OBJECT_RADIUS: u32 = 0x40CFEB04;
const BOAT_INERTIA_MASS_INV: [u32; 4] = [0x376F39A3, 0x376C107F, 0x394AF837, 0x3903126F];
const BOAT_LINEAR_VELOCITY: [u32; 4] = [0x3AEAC7B1, 0x3E2126AC, 0x3B0F430C, 0];
const BOAT_ANGULAR_VELOCITY: [u32; 4] = [0x3D111413, 0xBABCC02B, 0x3DFB3688, 0];

/// The collision input `0x20017E80`: +0x04 tolerance, +0x20 / +0x30 offsets, +0x40 scale.
const TOLERANCE: u32 = 0x3DCC_CCCD;
const AABB32_OFFSET: [u32; 4] = [0x45800000, 0x447A0000, 0x45800000, 0];
const AABB32_SCALE: [u32; 4] = [0x487FFC00, 0x49831063, 0x487FFC00, 0];

/// Simulation `0x20007400` `+0x18` before the captured step (the step info's start `0x4263B9B8`) and
/// the game's step `+0x1C` (`0x3C88164F`): `World::step_begin` from them gives the captured step info
/// (`hkp::world` tests).
const PSI_BEFORE: u32 = 0x4263_B9B8;
const GAME_DT: u32 = 0x3C88_164F;

/// The 13 child records `0x1EBBCA00 + 0x20·k`: min (+0x00..+0x08), max (+0x10..+0x18), rank (+0x1F).
const CAPTURED_CHILD_RECORDS: [([u32; 3], [u32; 3], u8); 13] = [
    ([0x24F8CD80, 0x3DBA3400, 0x603F6200], [0x24FEA2C0, 0x3DCB7280, 0x6045C700], 7),
    ([0x24F44080, 0x3DC6D740, 0x60401100], [0x24FABD00, 0x3DCBD940, 0x6045ED00], 3),
    ([0x24F75AC0, 0x3DBAC480, 0x60491100], [0x24FFAFC0, 0x3DC33500, 0x6052D680], 5),
    ([0x24FE7600, 0x3DBAFF40, 0x604C7500], [0x25048080, 0x3DC2CD40, 0x6051EE80], 12),
    ([0x24F77880, 0x3DA12940, 0x60444C00], [0x25045040, 0x3DB50940, 0x60512280], 6),
    ([0x24F6ADC0, 0x3DA9E140, 0x6048C400], [0x24FEE000, 0x3DBD5FC0, 0x6051CE80], 4),
    ([0x24FCE780, 0x3DAA3980, 0x6043B000], [0x25051A00, 0x3DBDB800, 0x604CBB00], 9),
    ([0x24FB67C0, 0x3DA0E100, 0x60497580], [0x25075E00, 0x3DBDBF00, 0x60549200], 8),
    ([0x24F02EC0, 0x3DA1D980, 0x603BBA00], [0x25001200, 0x3DBDA740, 0x604B9C00], 1),
    ([0x24F35980, 0x3DB9E680, 0x6043DB80], [0x24F92600, 0x3DCB24C0, 0x604A3A80], 2),
    ([0x24FE6A80, 0x3DA0DA40, 0x604D2200], [0x25177A00, 0x3DBC8580, 0x60685380], 11),
    ([0x24EF5C40, 0x3DA0A6C0, 0x603AC500], [0x25178E00, 0x3DD12980, 0x60686A80], 0),
    ([0x24FE1F00, 0x3DBBF300, 0x60446B80], [0x25054D40, 0x3DC2AE80, 0x604D6300], 10),
];

/// The boat's entity record `0x1EBB8030`..`0x1EBB804F` (boundingVolumeData): min[3], the expansion min
/// bytes and shift, max[3], the expansion max bytes and `+0x4F`. This and the next table are the
/// output of `boat_record_consts.py` (notes repo, [`havok_contact/n7/gate/broadphase/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/havok_contact/n7/gate/broadphase)) over `mercs2_probe
/// dump-read <capture> 1EBB8030 32` and `1EBBCA00 416`.
const CAPTURED_ENTITY_RECORD: [u32; 8] = [0x24EF5C40, 0x3DA0A6C0, 0x603AC500, 0x0722A022, 0x25178E00, 0x3DD12980, 0x60686A80, 0x00228A22];

/// The 13 child records' words `+0x0C` (expansion min bytes, shift) and `+0x1C` (expansion max bytes,
/// rank) at `0x1EBBCA00 + 0x20·k`.
const CAPTURED_CHILD_EXPANSION_WORDS: [[u32; 2]; 13] = [
    [0x0430EC28, 0x0730A83C],
    [0x04309C24, 0x0328F848],
    [0x0520741C, 0x05189222],
    [0x05108E10, 0x0C104C18],
    [0x0528C238, 0x0628A82A],
    [0x05187420, 0x04209A1C],
    [0x0520D020, 0x091C721C],
    [0x0524DE32, 0x08289E28],
    [0x0534D23C, 0x0130F632],
    [0x05145616, 0x0214AC20],
    [0x0628FC2E, 0x0B28A72A],
    [0x0722A022, 0x00228A22],
    [0x051CCC18, 0x0A186620],
];

fn v4(w: [u32; 4]) -> [f32; 4] {
    w.map(f32::from_bits)
}

/// A built body's list shape as the narrowphase takes it.
fn list_of(b: &BuiltBody) -> ListShape {
    match &b.shape {
        Some(BodyShape::List(l)) => l.to_list_shape().unwrap_or_else(|e| panic!("{e}")),
        other => panic!("the body's shape is not a list: {other:?}"),
    }
}

/// A list root's list.
fn root_list(s: &RootShape) -> &ListShape {
    match s {
        RootShape::List(l) => l,
        RootShape::Convex(c) => panic!("a {} root, not a list", c.class_name()),
    }
}

/// The captured scene: the world before the captured step with the boat (handle 0) in an active
/// island and the terrain (handle 1) in the fixed island, neither in the broadphase, and their pair
/// (boat, terrain) reported, the captured entry's order (`0x1EB17E00`: collA the boat, collB the
/// terrain).
fn scene() -> HavokWorld {
    let (mut f, arch) = construction::open_wad();
    let (_, boats, _, _) = construction::first_mission_boat(&mut f, &arch);
    let terrains = construction::first_mission_terrain(&mut f, &arch);
    let (built_boat, built_terrain) = (&boats[0], &terrains[0]);
    let boat_shape = list_of(built_boat);
    let terrain_shape = list_of(built_terrain);

    let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
    m.rotation = BOAT_ROTATION.map(v4);
    m.translation = v4(BOAT_TRANSLATION);
    m.com0 = v4(BOAT_COM0);
    m.com1 = v4(BOAT_COM1);
    m.rot0 = v4(BOAT_ROT0);
    m.rot1 = v4(BOAT_ROT1);
    m.com_local = v4(BOAT_COM_LOCAL);
    m.delta_angle = v4(BOAT_DELTA_ANGLE);
    m.object_radius = f32::from_bits(BOAT_OBJECT_RADIUS);
    m.inertia_and_mass_inv = v4(BOAT_INERTIA_MASS_INV);
    m.linear_velocity = v4(BOAT_LINEAR_VELOCITY);
    m.angular_velocity = v4(BOAT_ANGULAR_VELOCITY);
    // The built materials (the captured `0x1EBB8080` and `0x1EC16A80`); the uids and the boat's delay 0
    // (its contact listener's) are the world's and the boat's, after construction.
    let mut boat = RigidBody::new(m, built_boat.body.material, 0x55, 0);
    boat.contact_listeners.push(Box::new(ContactPointCounter::default()));
    let terrain = RigidBody::new(Motion::new_fixed([-1800.0, 0.0, 2200.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), built_terrain.body.material, 9, 0xFFFF);
    let world = World { current_psi_time: f32::from_bits(PSI_BEFORE), ..World::default() };
    let input = CollisionInput {
        tolerance: f32::from_bits(TOLERANCE),
        aabb32_offset_low: v4(AABB32_OFFSET),
        aabb32_offset_high: v4(AABB32_OFFSET),
        aabb32_scale: v4(AABB32_SCALE),
        step_info: mercs2_physics::hkp::StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 0.0, inv_delta_time: 0.0 },
        flag68: 0,
    };
    let mut w = HavokWorld::new(world, input, QualityInputs::opening_level(), GroupFilter { layer_table: LAYER_TABLE }, Broadphase::opening_level());
    let b = w.create_entity(boat, RootShape::List(boat_shape), built_boat.collision_filter_info, built_boat.quality_type);
    let t = w.create_entity(terrain, RootShape::List(terrain_shape), built_terrain.collision_filter_info, built_terrain.quality_type);
    assert_eq!((b, t), (0, 1));
    w.add_entity_to_island(b, ACTIVATE);
    w.add_entity_to_island(t, ACTIVATE);
    w.pair_added(b, t, &mut NoListener);
    w
}

/// One step of the world's jobs without the broadphase jobs (the scene's bodies are not in the
/// broadphase and their pair is reported by the scene): stepBegin, the integrate job and the
/// narrowphase job of each active island, the finish.
fn step_without_broadphase(w: &mut HavokWorld, dt: f32) {
    let step = w.step_begin(dt, &mut NoListener);
    w.apply_actions(&step, &mut |_, _, _| {});
    let islands = w.active_islands().to_vec();
    for &i in &islands {
        w.integrate_job(i, &step);
    }
    for &i in islands.iter().rev() {
        w.narrowphase_job(i, &mut NoListener);
    }
    w.step_finish(&mut NoListener);
}

#[test]
fn the_first_mission_boat_on_its_terrain_cell_matches_the_capture() {
    let mut w = scene();
    let (b, t) = (0, 1);
    // The captured state is the step's after its integrate: the step begun, `FUN_008EF520` on the
    // boat, then the boat's island's narrowphase job.
    w.step_begin(f32::from_bits(GAME_DT), &mut NoListener);
    let motion = w.motion(b).clone();
    w.narrowphase.update_aabb(b, &motion);
    let island = w.entities.bodies[b].island().expect("the boat is in an island");
    w.narrowphase_job(island, &mut NoListener);
    let np = &w.narrowphase;

    // FUN_008EF520 at the captured post-integrate transform reproduces the 13 records.
    let records: Vec<([u32; 3], [u32; 3], u8)> = np.body(b).child_aabbs.as_ref().expect("the boat's child records").iter().map(|r: &ChildAabb32| (r.min, r.max, r.sort_index)).collect();
    assert_eq!(records, CAPTURED_CHILD_RECORDS);
    // The entity record +0x30..+0x4F, expansion bytes included, and every child's expansion words
    // (+0x0C, +0x1C with the rank byte), from the transcription of FUN_008EF520 at the captured motion
    // state.
    let e: EntityAabb = np.body(b).entity_aabb.expect("the boat's entity record");
    assert_eq!(e.words(), CAPTURED_ENTITY_RECORD);
    let words = |x: &Expansion, last: u8| [u32::from_le_bytes([x.min[0], x.min[1], x.min[2], x.shift]), u32::from_le_bytes([x.max[0], x.max[1], x.max[2], last])];
    let expansions: Vec<[u32; 2]> = np.body(b).child_aabbs.as_ref().expect("the boat's child records").iter().map(|r| words(&r.expansion, r.sort_index)).collect();
    assert_eq!(expansions, CAPTURED_CHILD_EXPANSION_WORDS);

    // The child cache: NULL (0,0)..(10,0), the convex-vs-MOPP entry (11,0), NULL (12,0).
    let mut want: Vec<(u32, u32, u8)> = (0..13).map(|k| (k, 0, 0)).collect();
    want[11].2 = 2;
    assert_eq!(w.child_entries(b, t), want);

    // Hull 11's query box in the terrain's frame returns no key, so its 1n stream is empty.
    let hull = match &root_list(np.body(b).pair_shape()).child(11).shape {
        ChildShape::Convex(Convex::Vertices(h)) => h.clone(),
        other => panic!("child 11 is a hull, not {other:?}"),
    };
    let mopp = match &root_list(np.body(t).pair_shape()).child(0).shape {
        ChildShape::Mopp(m) => m.clone(),
        ChildShape::Convex(_) => panic!("the terrain child is a MOPP"),
    };
    let b_t_a = inverse(&a_inverse_times_b(&motion_transform(w.motion(b)), &motion_transform(w.motion(t))));
    let aabb = hull.get_aabb(&b_t_a, st(ld(f32::from_bits(TOLERANCE)) * 0.5));
    let keys = query_aabb(&mopp.code, &mopp.info, [aabb.min[0], aabb.min[1], aabb.min[2]], [aabb.max[0], aabb.max[1], aabb.max[2]]).expect("MOPP query");
    assert!(keys.is_empty(), "keys {keys:?}");
    assert!(w.triangle_entries(b, t, 11, 0).is_empty());

    // No contact point.
    let mgr = w.entry_manager(b, t);
    assert_eq!(w.entities.managers[mgr].atom.num_contact_points(), 0);
    assert_eq!(entry_bodies(w.track_of(b, t)), [(b, t)]);
}

/// The boat without its buoyancy falls from the captured state about 62 m onto the cell's sea floor:
/// complete Havok steps (the world's jobs with the narrowphase) through the first contact and ten
/// seconds after it. No capture holds this, so it gates no number: it checks that the first point
/// comes from hull child 11's triangle entries, that every manager point lies within the tolerance
/// (dist < 0.1), and that the boat does not pass through the floor.
#[test]
fn the_boat_dropped_on_its_cell_lands_on_hull_11_contact_points() {
    let mut w = scene();
    let dt = f32::from_bits(GAME_DT);
    let mut first_contact = None;
    for n in 0..1200 {
        step_without_broadphase(&mut w, dt);
        let m = &w.entities.managers[w.entry_manager(0, 1)];
        for p in &m.atom.points {
            assert!(p.distance() < f32::from_bits(TOLERANCE), "step {n}: point distance {} past the tolerance", p.distance());
        }
        let y = w.motion(0).translation[1];
        match first_contact {
            None if m.atom.num_contact_points() > 0 => {
                first_contact = Some((n, y));
                let tris = w.triangle_entries(0, 1, 11, 0);
                assert!(tris.iter().any(|&(_, cmd, np)| cmd == 4 && np > 0), "step {n}: {tris:?}");
            }
            Some((f, y0)) => {
                assert!(y > y0 - FALL_THROUGH_MARGIN, "step {n}: the boat at y {y}, {FALL_THROUGH_MARGIN} m under its first contact (step {f}, y {y0})");
                if n >= f + 600 {
                    return;
                }
            }
            None => {}
        }
    }
    panic!("the boat reached no contact in 20 s ({first_contact:?})");
}

/// How far under its height at the first contact the dropped boat may go: it lands at about 33 m/s,
/// 0.55 m a step.
const FALL_THROUGH_MARGIN: f32 = 1.5;
