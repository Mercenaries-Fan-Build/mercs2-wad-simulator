//! Scenes of joints in the world ([`super::havok_world`]): how a joint shares its bodies' island, its place among the
//! contacts, the queue, the removal, sleep and wake, and what jointed bodies do over many steps (a chain hangs, two
//! boxes fall and rest, motors turn and let go, the captured ragdoll template falls). The rows and the solve have the
//! exe's numbers in [`super::joint_gate`]; no capture shows one of these courses, so each scene checks the listing's
//! rule or the joint's own geometry on a synthetic world.

use super::broadphase::Broadphase;
use super::entity::{ConstraintRef, Deactivator, RigidBody};
use super::havok_world::{HavokWorld, NoListener, ACTIVATE, DO_NOT_ACTIVATE};
use super::input::{CollisionInput, QualityInputs};
use super::joint::{JointData, LimitedHinge, PositionMotor, Ragdoll};
use super::joint_gate::{motor, parse, words, Object, ISLAND};
use super::motion::{matrix_to_quat, Motion, MOTION_STABILIZED_BOX_INERTIA};
use super::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
use super::narrowphase_scenes::{box_hull, floor_hull, material, OPEN};
use super::shape::{Convex, RootShape};
use super::world::World;

const STEP: f32 = 1.0 / 60.0;
/// Every live ragdoll body's filter info: system group 9, layer 20.
const RAGDOLL: u32 = 0x0009_0014;
/// The opening level's terrain layer, which layer 20 meets.
const TERRAIN: u32 = 0x0005_0001;

fn world(filter: GroupFilter) -> HavokWorld {
    HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), filter, Broadphase::opening_level())
}

fn game_world() -> HavokWorld {
    world(GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE })
}

/// A box of density 500 at `p`, of the template bodies' motion type and damping, outside the world.
fn part(w: &mut HavokWorld, p: [f32; 3], half: [f32; 3], filter: u32) -> usize {
    let mut m = Motion::new([p[0], p[1], p[2], 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x79, 2);
    m.motion_type = MOTION_STABILIZED_BOX_INERTIA;
    let mass = 4000.0 * half[0] * half[1] * half[2];
    m.set_mass(mass);
    let i = |a: f32, b: f32| mass / 3.0 * (a * a + b * b);
    m.set_inertia_local([i(half[1], half[2]), i(half[0], half[2]), i(half[0], half[1])]);
    (m.linear_damping, m.angular_damping) = (0.3, 0.4);
    let mut body = RigidBody::new(m, material(), 0xFFFF_FFFF, 0);
    body.set_deactivator(Deactivator::Spatial, None);
    w.create_entity(body, RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], half))), filter, 3)
}

fn fixed(w: &mut HavokWorld, p: [f32; 3], shape: Convex, filter: u32) -> usize {
    w.create_entity(RigidBody::new(Motion::new_fixed([p[0], p[1], p[2], 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(), 0xFFFF_FFFF, 0xFFFF), RootShape::Convex(shape), filter, 1)
}

/// A body's axes and position.
fn place(w: &HavokWorld, e: usize) -> ([[f32; 3]; 3], [f32; 3]) {
    let m = &w.entities.bodies[e].motion;
    (m.rotation.map(|c| [c[0], c[1], c[2]]), [m.translation[0], m.translation[1], m.translation[2]])
}

fn ragdoll_at(w: &HavokWorld, a: usize, b: usize, pivot: [f32; 3], twist: [f32; 3], plane: [f32; 3]) -> Ragdoll {
    let ((ra, ta), (rb, tb)) = (place(w, a), place(w, b));
    let mut r = Ragdoll::new();
    r.set_in_world_space((&ra, ta), (&rb, tb), pivot, twist, plane);
    r
}

fn hinge_at(w: &HavokWorld, a: usize, b: usize, pivot: [f32; 3], axis: [f32; 3]) -> LimitedHinge {
    let ((ra, ta), (rb, tb)) = (place(w, a), place(w, b));
    let mut h = LimitedHinge::new();
    h.set_in_world_space((&ra, ta), (&rb, tb), pivot, axis);
    h
}

fn out(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|k| m[0][k] * v[0] + m[1][k] * v[1] + m[2][k] * v[2])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// A joint's error now: the distance between its two pivots, and the angle between its two first axes.
fn error(w: &HavokWorld, joint: usize) -> (f32, f32) {
    let j = &w.entities.joints[joint];
    let f = match &j.data {
        JointData::LimitedHinge(h) => h.frames,
        JointData::Ragdoll(r) => r.frames,
        JointData::RagdollLimits(r) => r.frames,
        JointData::Prismatic(p) => p.frames,
    };
    let ((ra, ta), (rb, tb)) = (place(w, j.body_a), place(w, j.body_b));
    let (pa, pb) = (out(&ra, f.pivot_a), out(&rb, f.pivot_b));
    let d = [0, 1, 2].map(|k| pa[k] + ta[k] - pb[k] - tb[k]);
    let c = dot(out(&ra, f.axes_a[0]), out(&rb, f.axes_b[0]));
    (dot(d, d).sqrt(), c.clamp(-1.0, 1.0).acos())
}

fn step(w: &mut HavokWorld) {
    w.step(STEP, &mut NoListener, &mut |_, _, _| {});
}

fn island_of(w: &HavokWorld, e: usize) -> usize {
    w.entities.bodies[e].island().expect("the entity is in an island")
}

/// A chain of six boxes hung from a fixed one by ragdoll joints, the last thrown sideways: its joints open while
/// the throw is worst (measured: a pivot by 2.5 cm, a cone of 0.5 to 0.56, some 30 of 1200 steps past the limit) and
/// close again, and it ends hanging down with its pivots within 1 mm. The boxes
/// touch end to end all the time; as a ragdoll's bodies they share a system group, so no two of them ever meet.
#[test]
fn a_hanging_chain_gives_under_a_throw_and_closes_again() {
    let mut w = game_world();
    let half = [0.1, 0.25, 0.1];
    let top = fixed(&mut w, [0.0, 10.5, 0.0], Convex::Vertices(box_hull([0.0; 3], [0.5; 3])), RAGDOLL);
    let mut links = vec![top];
    let mut joints = Vec::new();
    for i in 0..6 {
        let y = 10.0 - 0.5 * i as f32;
        let link = part(&mut w, [0.0, y - 0.25, 0.0], half, RAGDOLL);
        let mut r = ragdoll_at(&w, link, links[i], [0.0, y, 0.0], [0.0, -1.0, 0.0], [1.0, 0.0, 0.0]);
        r.cone.max_angle = 0.5;
        (r.plane.min_angle, r.plane.max_angle) = (-0.5, 0.5);
        joints.push(w.entities.create_joint(link, links[i], JointData::Ragdoll(r), 1));
        links.push(link);
    }
    for &e in &links {
        w.add_entity(e, ACTIVATE, &mut NoListener);
    }
    for &j in &joints {
        assert!(w.add_joint(j, &mut NoListener));
    }
    let island = island_of(&w, links[1]);
    assert_eq!((w.active_islands(), w.island(island).entities.len(), w.island(island).num_constraints), (&[island][..], 6, 6));
    w.entities.bodies[links[6]].motion.set_linear_velocity([6.0, 0.0, 2.0, 0.0]);
    let (mut gap, mut cone, mut swing) = (0.0f32, 0.0f32, 0.0f32);
    // The steps that end with a joint open by more than a centimetre, or turned 0.02 past its cone.
    let (mut open, mut past) = (0, 0);
    for _ in 0..1200 {
        step(&mut w);
        open += usize::from(joints.iter().any(|&j| error(&w, j).0 > 0.01));
        past += usize::from(joints.iter().any(|&j| error(&w, j).1 > 0.52));
        for &j in &joints {
            let (d, a) = error(&w, j);
            (gap, cone) = (gap.max(d), cone.max(a));
        }
        swing = swing.max(place(&w, links[6]).1[0]);
        assert!(links.iter().all(|&e| w.narrowphase.body(e).collision_entries.is_empty()));
    }
    let end = place(&w, links[6]).1;
    println!("[joints] chain: gap {gap}, cone {cone} of 0.5, {open} steps open, {past} past the cone, swing {swing}, end {end:?}");
    assert!(swing > 0.5, "the chain swung: {swing}");
    assert!(gap < 0.03 && cone < 0.6 && open < 20 && past < 40, "gap {gap}, cone {cone}, {open} steps open, {past} past");
    let rest = joints.iter().map(|&j| error(&w, j).0).fold(0.0f32, f32::max);
    assert!(rest < 0.002 && end[0].abs() < 0.1 && (end[1] - 7.25).abs() < 0.02, "{rest} {end:?}");
}

/// Two boxes on a hinge fall onto the floor, come to rest and go to sleep together, as one island; waking one wakes the
/// other. The floor's contacts and the joint are the same body's master constraints, in the order of their key
/// (priority, uid of A, uid of B).
#[test]
fn two_joined_boxes_fall_rest_sleep_and_wake_together() {
    let mut w = world(OPEN);
    let floor = fixed(&mut w, [0.0; 3], floor_hull(), 0);
    let half = [0.4, 0.2, 0.4];
    let (a, b) = (part(&mut w, [-0.5, 1.0, 0.0], half, 0), part(&mut w, [0.5, 1.0, 0.0], half, 0));
    for e in [floor, a, b] {
        w.add_entity(e, ACTIVATE, &mut NoListener);
    }
    let h = hinge_at(&w, a, b, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
    let j = w.entities.create_joint(a, b, JointData::LimitedHinge(h), 1);
    w.add_joint(j, &mut NoListener);
    let island = island_of(&w, a);
    assert_eq!((island_of(&w, b), w.entities.joints[j].island(), w.island(island).num_constraints), (island, Some(island), 1));
    let mut gap = 0.0f32;
    let mut order = None;
    let slept = (0..900).find(|_| {
        step(&mut w);
        gap = gap.max(error(&w, j).0);
        let master = w.entities.bodies[a].constraints_master();
        if master.len() == 2 {
            order.get_or_insert_with(|| master.to_vec());
        }
        !w.island(island).is_active()
    });
    let (ya, yb) = (place(&w, a).1[1], place(&w, b).1[1]);
    println!("[joints] hinged boxes: asleep after {slept:?} steps, gap {gap}, heights {ya} {yb}");
    assert!(slept.is_some(), "they never slept");
    assert!(gap < 0.01 && (ya - 0.2).abs() < 0.02 && (yb - 0.2).abs() < 0.02, "gap {gap}, heights {ya} {yb}");
    assert_eq!(w.island(island).entities, [a, b]);
    // uid(floor) 0 < uid(b) 2, and the floor's manager has the body A or B by the dispatcher's order.
    let order = order.expect("the floor's contact");
    assert!(order.contains(&ConstraintRef::Joint(j)) && order.iter().any(|c| matches!(c, ConstraintRef::Contact(_))), "{order:?}");
    w.activate(b);
    step(&mut w);
    assert!(w.island(island).is_active() && w.island(island).entities == [a, b]);
}

/// An add wakes nothing by itself, but a joint between a sleeping body and a moving one puts both in one island, which
/// wakes the sleeper (`0x6B12BC`). Taking the joint out asks for a split, and the two go their ways again.
#[test]
fn a_joint_merges_islands_and_its_removal_splits_them() {
    let mut w = world(OPEN);
    let half = [0.2; 3];
    let (a, b, c) = (part(&mut w, [0.0, 50.0, 0.0], half, 0), part(&mut w, [3.0, 50.0, 0.0], half, 0), part(&mut w, [6.0, 50.0, 0.0], half, 0));
    for (e, on) in [(a, ACTIVATE), (b, DO_NOT_ACTIVATE), (c, DO_NOT_ACTIVATE)] {
        w.add_entity(e, on, &mut NoListener);
    }
    let joint = |w: &mut HavokWorld, a: usize, b: usize, x: f32| {
        let r = ragdoll_at(w, a, b, [x, 50.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        w.entities.create_joint(a, b, JointData::Ragdoll(r), 1)
    };
    let (bc, ab) = (joint(&mut w, b, c, 4.5), joint(&mut w, a, b, 1.5));
    w.add_joint(bc, &mut NoListener);
    assert!(!w.island(island_of(&w, c)).is_active() && island_of(&w, b) == island_of(&w, c), "two sleepers sleep on");
    w.add_joint(ab, &mut NoListener);
    let island = island_of(&w, a);
    assert!([b, c].iter().all(|&e| island_of(&w, e) == island) && w.island(island).is_active());
    for _ in 0..10 {
        step(&mut w);
    }
    let fell = [a, b, c].map(|e| 50.0 - place(&w, e).1[1]);
    assert!(fell.iter().all(|&y| y > 0.05 && (y - fell[0]).abs() < 1e-2), "they fall together: {fell:?}");
    w.remove_joint(ab, &mut NoListener);
    assert_eq!((w.entities.joints[ab].island(), w.island(island).num_constraints, w.island(island).split_requested()), (None, 1, true));
    for _ in 0..9 {
        step(&mut w);
    }
    assert!(island_of(&w, a) != island_of(&w, b) && island_of(&w, b) == island_of(&w, c), "the split leaves b and c joined");
    assert_eq!([a, b].map(|e| w.island(island_of(&w, e)).num_constraints), [0, 1]);
    assert_eq!(w.entities.joints[bc].island(), Some(island_of(&w, b)));
}

/// Removing a body takes its joints out with it, the ones it is master of and the ones it is slave of (`0x8F4A8F`–
/// `0x8F4B8E`); a joint asked for while the world is locked waits for the unlock; and what a joint held is let go of
/// when its maker drops it.
#[test]
fn a_bodys_joints_leave_with_it_and_a_locked_add_waits() {
    struct AddOnStep(usize, bool);
    impl super::EntityListener for AddOnStep {
        fn entity_added(&mut self, w: &mut HavokWorld, _: usize) {
            self.1 = w.add_joint(self.0, &mut NoListener);
        }
        fn entity_removed(&mut self, _: &mut HavokWorld, _: usize) {}
        fn entity_activated(&mut self, _: &mut HavokWorld, _: usize) {}
        fn entity_deactivated(&mut self, _: &mut HavokWorld, _: usize) {}
    }
    let mut w = world(OPEN);
    let bodies: Vec<usize> = (0..3).map(|i| part(&mut w, [i as f32, 50.0, 0.0], [0.2; 3], 0)).collect();
    let m = w.entities.create_motor(PositionMotor::new(-5.0, 5.0, 0.8, 1.0, 1.0, 0.5));
    let joints: Vec<usize> = (0..2)
        .map(|i| {
            let mut r = ragdoll_at(&w, bodies[i], bodies[i + 1], [i as f32 + 0.5, 50.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
            r.motors = [Some(m); 3];
            w.entities.create_joint(bodies[i], bodies[i + 1], JointData::Ragdoll(r), 1)
        })
        .collect();
    assert_eq!(w.entities.motors[m].references, 7);
    w.add_entity(bodies[0], ACTIVATE, &mut NoListener);
    let mut l = AddOnStep(joints[0], true);
    w.add_entity(bodies[1], ACTIVATE, &mut l);
    assert!(!l.1, "queued");
    assert!(w.entities.joints[joints[0]].island().is_some() && w.pending_operations() == 0, "added by the unlock");
    w.add_entity(bodies[2], ACTIVATE, &mut NoListener);
    w.add_joint(joints[1], &mut NoListener);
    assert_eq!((w.entities.bodies[bodies[1]].constraints_master(), w.entities.bodies[bodies[1]].constraints_slave()), (&[ConstraintRef::Joint(joints[1])][..], &[ConstraintRef::Joint(joints[0])][..]));
    w.remove_entity(bodies[1], &mut NoListener);
    assert!(joints.iter().all(|&j| w.entities.joints[j].island().is_none()));
    assert!([0, 2].iter().all(|&i| w.entities.bodies[bodies[i]].constraints_master().is_empty() && w.entities.bodies[bodies[i]].constraints_slave().is_empty()));
    step(&mut w);
    for &e in &bodies {
        w.release_entity(e);
    }
    assert!(w.entities.bodies.get(bodies[1]).is_some(), "the joints still hold the removed body");
    for &j in &joints {
        w.release_joint(j);
    }
    assert!(w.entities.bodies.get(bodies[1]).is_none() && w.entities.joints.is_empty());
    assert_eq!(w.entities.motors[m].references, 1);
    w.entities.release_motor(m);
    assert!(w.entities.motors.is_empty());
}

/// The angle of `e` about +Y from where it was made.
fn turn(w: &HavokWorld, e: usize) -> f32 {
    let r = w.entities.bodies[e].motion.rotation;
    (-r[0][2]).atan2(r[0][0])
}

/// The powered / limp switch (`0x88A630` / `0x88A6C0`) on an arm hinged about the vertical: powered, the motor brings
/// it back to the pose it was made in and holds it there; limp, a push turns it until the limit stops it.
#[test]
fn a_powered_hinge_goes_home_and_a_limp_one_to_its_limit() {
    let mut w = world(OPEN);
    let post = fixed(&mut w, [0.0, 50.0, 0.0], Convex::Vertices(box_hull([0.0; 3], [0.1; 3])), 0);
    let arm = part(&mut w, [1.0, 50.0, 0.0], [0.5, 0.1, 0.1], 0);
    let mut h = hinge_at(&w, arm, post, [0.0, 50.0, 0.0], [0.0, 1.0, 0.0]);
    (h.limit.min_angle, h.limit.max_angle) = (-1.0, 1.0);
    let m = w.entities.create_motor(PositionMotor::new(-200.0, 200.0, 0.8, 1.0, 1.0, 0.5));
    h.motor = Some(m);
    let j = w.entities.create_joint(arm, post, JointData::LimitedHinge(h), 1);
    for e in [post, arm] {
        w.add_entity(e, ACTIVATE, &mut NoListener);
    }
    w.add_joint(j, &mut NoListener);
    let state = |w: &HavokWorld| match &w.entities.joints[j].data {
        JointData::LimitedHinge(h) => (h.motor_enabled, h.friction.enabled, h.target_angle),
        JointData::Ragdoll(_) | JointData::RagdollLimits(_) | JointData::Prismatic(_) => unreachable!(),
    };
    assert_eq!(state(&w), (false, true, 0.0));
    w.entities.bodies[arm].motion.set_angular_velocity([0.0, 2.0, 0.0, 0.0]);
    w.entities.bodies[arm].motion.set_linear_velocity([0.0, 0.0, -2.0, 0.0]);
    let mut far = 0.0f32;
    for _ in 0..120 {
        step(&mut w);
        far = far.max(turn(&w, arm).abs());
    }
    println!("[joints] limp arm: as far as {far}, now {}", turn(&w, arm));
    assert!(far > 0.95 && far < 1.1, "the limit at 1 stops it: {far}");
    w.entities.power_ragdoll(&[j]);
    assert_eq!(state(&w), (true, false, 0.0));
    for _ in 0..240 {
        step(&mut w);
    }
    println!("[joints] powered arm: {}", turn(&w, arm));
    assert!(turn(&w, arm).abs() < 0.02, "home: {}", turn(&w, arm));
    w.entities.limp_ragdoll(&[j]);
    assert_eq!(state(&w), (false, true, 0.0));
}

/// The captured ragdoll template (its 11 joints as the mid-mission dump holds them, its 12 bodies' poses, centres of
/// mass, masses and inertias) dropped onto a floor: it falls, every pivot stays together, it comes to rest on the floor
/// and its one island goes to sleep. The shapes are not the template's: a box of 0.07 m half extents at each body's
/// centre of mass stands in for the capsules, which the next job brings.
#[test]
fn the_captured_template_falls_and_sleeps() {
    let mut w = game_world();
    let row: Vec<&str> = ISLAND.lines().nth(2).expect("the template at rest").split('\t').collect();
    let floor = fixed(&mut w, [0.0; 3], floor_hull(), TERRAIN);
    let mut bodies = Vec::new();
    let (acc, places): (Vec<Vec<u32>>, Vec<Vec<u32>>) = (row[2].split(';').map(words).collect(), row[3].split(';').map(words).collect());
    for (a, t) in acc.iter().zip(&places) {
        let f = |v: &[u32], k: usize| f32::from_bits(v[k]);
        let axes = [0, 4, 8].map(|o| [f(t, o), f(t, o + 1), f(t, o + 2), 0.0]);
        let at = [f(t, 12), f(t, 13), f(t, 14)];
        let com = [0, 1, 2].map(|k| f(a, 16 + k) - at[k]);
        let local = axes.map(|c| c[0] * com[0] + c[1] * com[1] + c[2] * com[2]);
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 106, 68, 2);
        m.motion_type = MOTION_STABILIZED_BOX_INERTIA;
        m.com_local = [local[0], local[1], local[2], 0.0];
        m.set_position_and_rotation([at[0], at[1] + 0.5, at[2], 0.0], matrix_to_quat(&axes));
        m.set_inertia_inv_local([f(a, 12), f(a, 13), f(a, 14)]);
        m.set_mass_inv(f(a, 15));
        (m.linear_damping, m.angular_damping) = (0.3, 0.4);
        let mut body = RigidBody::new(m, material(), 0xFFFF_FFFF, 0xFFFF);
        body.set_deactivator(Deactivator::Spatial, None);
        bodies.push(w.create_entity(body, RootShape::Convex(Convex::Vertices(box_hull(local, [0.07; 3]))), RAGDOLL, 3));
    }
    w.add_entity(floor, ACTIVATE, &mut NoListener);
    w.add_entities(&bodies, ACTIVATE, &mut NoListener);
    let mut joints = Vec::new();
    for j in row[1].split('|') {
        let c: Vec<&str> = j.split('/').collect();
        let slots: Vec<Option<usize>> = c[2].split(';').map(|m| (m != "-").then(|| w.entities.create_motor(motor(&words(m))))).collect();
        let ix: Vec<usize> = c[3].split(',').map(|s| s.parse::<usize>().expect("an index") - 1).collect();
        let j = w.entities.create_joint(bodies[ix[0]], bodies[ix[1]], parse(c[0], &Object::new(words(c[1])), &slots), 1);
        for m in slots.into_iter().flatten() {
            w.entities.release_motor(m);
        }
        w.add_joint(j, &mut NoListener);
        joints.push(j);
    }
    let island = island_of(&w, bodies[0]);
    assert_eq!((w.island(island).entities.len(), w.island(island).num_constraints), (12, 11));
    let mut gap = 0.0f32;
    let slept = (0..3600).find(|_| {
        step(&mut w);
        gap = joints.iter().fold(gap, |g, &j| g.max(error(&w, j).0));
        w.active_islands().is_empty()
    });
    let heights: Vec<f32> = bodies.iter().map(|&e| w.entities.bodies[e].motion.com1[1]).collect();
    println!("[joints] template: asleep after {slept:?} steps, gap {gap}, heights {heights:?}");
    assert!(heights.iter().all(|&y| y > 0.0 && y < 0.6), "{heights:?}");
    assert!(gap < 0.05, "gap {gap}");
    assert!(slept.is_some(), "the template never slept");
    assert!(bodies.iter().all(|&e| island_of(&w, e) == island_of(&w, bodies[0])));
}
