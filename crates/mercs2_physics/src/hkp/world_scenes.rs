//! Scenes of the world ([`super::havok_world`]): one island's solve through the world's jobs with a
//! plane collide in the narrowphase's place, and the island operations no capture shows in progress
//! (the adds' islands, the merge and its queueing, the deferral to the finish, the split, sleep and
//! wake with the listeners' veto, the removal). The captures are snapshots: they pin what an
//! operation leaves (`n9_islands_gate`), not its course, so each scene here checks the listing's
//! rule on a synthetic world and says so.

use super::broadphase::{Broadphase, BroadphaseHandle};
use super::contact::{ContactPoint, ProcessEntry, FLAG_NEW};
use super::entities::{SEED_EPS, SEED_FACTOR};
use super::entity::{ConstraintRef, ContactPointCounter, Deactivator, Material, RigidBody, RESPONSE_SIMPLE_CONTACT};
use super::havok_world::{EntityListener, HavokWorld, NoListener, ACTIVATE, DO_NOT_ACTIVATE};
use super::input::{CollisionInput, QualityInputs};
use super::motion::Motion;
use super::narrowphase::entry_bodies;
use super::narrowphase_scenes::{box_hull, floor_hull, material, OPEN};
use super::shape::{Convex, RootShape};
use super::ufloat8;
use super::world::World;
use super::x87::{ld, st};

const HALF: [f32; 3] = [1.0, 0.5, 1.5];
const STEP: f32 = 1.0 / 60.0;

fn world() -> HavokWorld {
    HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), OPEN, Broadphase::opening_level())
}

/// A box of mass 1000 at height `y` (entity 1) and a fixed ground at the origin (entity 0), each in
/// its island (`0x6AF9A0`) and outside the broadphase, with one contact manager (box A, ground B,
/// priority 1).
fn scene(y: f32, velocity: [f32; 4], friction: f32, listener: bool) -> (HavokWorld, usize) {
    let mut w = world();
    let material = |friction| Material { response_type: RESPONSE_SIMPLE_CONTACT, friction, restitution: 0.0 };
    let hull = || RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], HALF)));
    let ground = w.create_entity(RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(1.0), 2, 0xFFFF), hull(), 0, 1);
    let mut m = Motion::new([0.0, y, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
    m.set_mass(1000.0);
    let i = |a: f32, b: f32| 1000.0 / 3.0 * (a * a + b * b);
    m.set_inertia_local([i(HALF[1], HALF[2]), i(HALF[0], HALF[2]), i(HALF[0], HALF[1])]);
    m.set_linear_velocity(velocity);
    let mut body = RigidBody::new(m, material(friction), 0xEB10, 0);
    if listener {
        body.contact_listeners.push(Box::new(ContactPointCounter::default()));
    }
    let b = w.create_entity(body, hull(), 0, 3);
    assert_eq!((ground, b), (0, 1));
    w.add_entity_to_island(ground, ACTIVATE);
    w.add_entity_to_island(b, ACTIVATE);
    let manager = w.entities.create_contact_manager(1, 0, 1);
    (w, manager)
}

/// The scene's collide: the box's four bottom corners against the plane y = 0, a point for each
/// corner within 0.1 (on the plane under the corner, normal +Y from the ground to the box,
/// distance the corner's height), added when new, refreshed through processContact, removed when
/// it leaves. A stand-in for the narrowphase job, with the island as the manager's constraint owner.
struct PlaneCollide {
    manager: usize,
    ids: [Option<u16>; 4],
}

impl PlaneCollide {
    fn collide(&mut self, w: &mut HavokWorld) {
        let m = &w.entities.bodies[1].motion;
        let corner = |sx: f32, sz: f32| {
            let l = [sx * HALF[0], -HALF[1], sz * HALF[2]];
            [0, 1, 2].map(|k| m.rotation[0][k] * l[0] + m.rotation[1][k] * l[1] + m.rotation[2][k] * l[2] + m.translation[k])
        };
        let corners = [corner(1.0, 1.0), corner(-1.0, 1.0), corner(-1.0, -1.0), corner(1.0, -1.0)];
        let mut refreshed = Vec::new();
        for (k, c) in corners.iter().enumerate() {
            let point = ContactPoint { position: [c[0], 0.0, c[2], 0.0], separating_normal: [0.0, 1.0, 0.0, c[1]] };
            match (c[1] < 0.1, self.ids[k]) {
                (true, None) => self.ids[k] = w.add_contact_point(self.manager, 1, point, &mut NoListener),
                (true, Some(id)) => refreshed.push(ProcessEntry { point, id }),
                (false, Some(id)) => {
                    w.remove_contact_point(self.manager, id, &mut NoListener);
                    self.ids[k] = None;
                }
                (false, None) => {}
            }
        }
        w.entities.process_contact(self.manager, 1, 0, &refreshed);
    }
}

/// A box falling onto the ground: it integrates alone until the collide adds its points, the step
/// after takes the solver path, the impulses it exports are never negative, and it comes to rest
/// on the ground; the slow-body reduction then holds its velocity at 0.
#[test]
fn a_falling_box_lands_and_rests() {
    let (mut w, manager) = scene(1.0, [0.0; 4], 0.5, false);
    let mut collide = PlaneCollide { manager, ids: [None; 4] };
    let mut first_solve = None;
    for n in 0..240 {
        let outcomes = w.step_with_collide(1.0 / 60.0, &mut |w, _| collide.collide(w));
        let [(_, outcome)] = &outcomes[..] else { panic!("one island is stepped: {outcomes:?}") };
        if outcome.solved && first_solve.is_none() {
            first_solve = Some(n);
        }
        assert!(w.entities.managers[manager].atom.properties.iter().all(|p| p.impulse >= 0.0), "step {n}");
    }
    assert!(first_solve.is_some_and(|n| n > 5), "{first_solve:?}");
    let m = &w.entities.bodies[1].motion;
    assert!((m.translation[1] - HALF[1]).abs() < 0.02, "rests at {:?}", m.translation);
    assert_eq!(m.linear_velocity, [0.0; 4], "{m:?}");
    assert_eq!(w.entities.managers[manager].atom.num_contact_points(), 4);
}

/// A box sliding on the ground slows and stops; each step's friction impulse stays inside the
/// bound the previous step's normal impulses set: |λt| summed over the iterations is at most
/// numSteps · f32(0.25 · μ̄ · Σλn).
#[test]
fn friction_stops_a_sliding_box_within_its_bound() {
    let (mut w, manager) = scene(HALF[1] - 0.001, [3.0, 0.0, 0.0, 0.0], 0.5, false);
    let mut collide = PlaneCollide { manager, ids: [None; 4] };
    w.step_with_collide(1.0 / 60.0, &mut |w, _| collide.collide(w));
    for n in 0..120 {
        let atom = &w.entities.managers[manager].atom;
        let mu = ufloat8::value(atom.properties.first().map_or(0, |p| p.friction));
        let bound = mu * atom.properties.iter().map(|p| p.impulse).sum::<f32>();
        w.step_with_collide(1.0 / 60.0, &mut |w, _| collide.collide(w));
        let d = w.entities.managers[manager].atom.info_data;
        let friction = (d[1] * d[1] + d[3] * d[3]).sqrt();
        assert!(friction <= bound * 1.0001 + 1e-3, "step {n}: |λt| {friction} past {bound}");
    }
    let m = &w.entities.bodies[1].motion;
    assert!(m.linear_velocity[0].abs() < 1e-3, "{:?}", m.linear_velocity);
    assert!(m.translation[0] > 0.3 && m.translation[0] < 1.5, "slid to {:?}", m.translation);
}

/// The seed path: with no listener on either body a new point's impulse is seeded at once and
/// keeps its new bit; with one, the island is asked for the deferred pass, which seeds the impulse
/// with the velocities of the next step's accumulator build and clears the bit.
#[test]
fn the_listener_count_picks_the_seed_path() {
    let point = ContactPoint { position: [1.0, 0.0, 1.5, 0.0], separating_normal: [0.0, 1.0, 0.0, -0.002] };
    let (mut free, manager) = scene(HALF[1], [0.0, -2.0, 0.0, 0.0], 0.5, false);
    let id = free.add_contact_point(manager, 1, point, &mut NoListener).unwrap();
    let m = &free.entities.managers[manager];
    let p = m.contact_point_properties(id);
    let k = st(1.0 / (ld(st(0.0 + ld(st(1.0 / 1000.0)))) + SEED_EPS));
    assert_eq!(p.impulse, st((ld(k) * SEED_FACTOR) * -2.0));
    assert_eq!((p.solver_data, p.data_a, p.flags & FLAG_NEW), (0.0, -0.002, FLAG_NEW));
    assert_eq!(m.callback_request_flags, 0);

    let (mut heard, manager) = scene(HALF[1], [0.0, -2.0, 0.0, 0.0], 0.5, true);
    let id = heard.add_contact_point(manager, 1, point, &mut NoListener).unwrap();
    assert_eq!(heard.entities.managers[manager].contact_point_properties(id).impulse, 0.0);
    assert_eq!(heard.entities.managers[manager].callback_request_flags, 1);
    heard.step_with_collide(1.0 / 60.0, &mut |_, _| {});
    let m = &heard.entities.managers[manager];
    assert_eq!(m.callback_request_flags & 1, 0);
    assert!(m.atom.properties[0].impulse > 0.0 && m.atom.properties[0].flags & FLAG_NEW == 0, "{:?}", m.atom.properties[0]);
}

/// A listener that installs one modifier on every added point.
struct Installer(super::contact::ConstraintModifier);

impl super::entity::ContactListener for Installer {
    fn contact_point_added(&mut self, event: &mut super::contact::ContactPointAddedEvent<'_>) {
        event.constraint.add_modifier(self.0);
    }
    fn contact_point_confirmed(&mut self, _event: &mut super::contact::ContactPointConfirmedEvent<'_>) {}
    fn contact_point_removed(&mut self, _event: &super::contact::ContactPointRemovedEvent<'_>) {}
    fn contact_process(&mut self, _event: &super::contact::ContactProcessEvent<'_>) {}
}

/// With the island as the constraint owner the exe adds a first point's constraint before the added listeners run
/// (`0x8D3DCD` → `0x8EB4C0` → `0x8E1030`), so two installs on that point both stay on the chain (`0x8E0F20`'s
/// in-island arm) and the record takes their flags; the port plays the add after the listeners and gives them the
/// exe's state. Without the island add (a listener seeing no record) the second install would cut the first off.
/// After the add, the record's flags are the chain's (`0x8E1140`) with the deferred-pass request (1).
#[test]
fn a_first_points_installs_see_the_island_add() {
    use super::contact::ConstraintModifier;
    let point = ContactPoint { position: [1.0, 0.0, 1.5, 0.0], separating_normal: [0.0, 1.0, 0.0, -0.002] };
    let (mut w, manager) = scene(HALF[1], [0.0, -2.0, 0.0, 0.0], 0.5, false);
    let mass = ConstraintModifier::MassChanger { factor_a: 1.0, factor_b: 2.0 };
    let soft = ConstraintModifier::SoftContact { factor_a: 0.003, factor_b: 10.0 };
    w.entities.bodies[1].contact_listeners.push(Box::new(Installer(soft)));
    w.entities.bodies[1].contact_listeners.push(Box::new(Installer(mass)));
    w.add_contact_point(manager, 1, point, &mut NoListener).unwrap();
    let m = &w.entities.managers[manager];
    assert!(m.in_island());
    assert_eq!(m.modifiers, [soft, mass], "listeners run last-added first, each install the new head");
    assert_eq!(m.callback_request_flags, 2 | 1);
}

/// A box (uid 0xEB10) touching five fixed bodies. Its master list is ordered by (priority, uid of
/// the instance's A, uid of its B), a new record after its equals, whatever order the first points
/// arrive in (`FUN_008E1030` `0x8E117D`–`0x8E11ED`); a record that leaves does not disturb the
/// order of the rest (`FUN_008E0BF0` `0x8E0CC8`–`0x8E0D13`). The winch capture's four boats, each
/// touching two fixed bodies as A, hold their two records in ascending uid of the fixed body.
#[test]
fn the_master_list_is_sorted_and_erased_in_order() {
    let (mut w, first) = scene(HALF[1], [0.0; 4], 0.5, false);
    let material = Material { response_type: RESPONSE_SIMPLE_CONTACT, friction: 1.0, restitution: 0.0 };
    let fixed = |w: &mut HavokWorld, uid: u32| {
        let e = w.entities.add_body(RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, uid, 0xFFFF));
        w.add_entity_to_island(e, ACTIVATE);
        e
    };
    let (f9, f5, f0xf000, f7) = (fixed(&mut w, 9), fixed(&mut w, 5), fixed(&mut w, 0xF000), fixed(&mut w, 7));
    // (priority, uid A, uid B): the box is A against uids 2 (scene), 9, 5 and against 7 at
    // priority 0; the fixed body 0xF000 is A against the box; a second manager against uid 5.
    let box_a_9 = w.entities.create_contact_manager(1, f9, 1);
    let box_a_5 = w.entities.create_contact_manager(1, f5, 1);
    let fixed_a = w.entities.create_contact_manager(f0xf000, 1, 1);
    let low_priority = w.entities.create_contact_manager(1, f7, 0);
    let box_a_5_again = w.entities.create_contact_manager(1, f5, 1);
    let point = ContactPoint { position: [0.0; 4], separating_normal: [0.0, 1.0, 0.0, 0.0] };
    let mut ids = Vec::new();
    for (m, cd_a) in [(box_a_9, 1), (fixed_a, f0xf000), (box_a_5, 1), (first, 1), (box_a_5_again, 1), (low_priority, 1)] {
        ids.push((m, w.add_contact_point(m, cd_a, point, &mut NoListener).unwrap()));
    }
    // Keys: (0, EB10, 7) < (1, EB10, 2) < (1, EB10, 5) = (1, EB10, 5) < (1, EB10, 9) < (1, F000, EB10).
    assert_eq!(w.entities.bodies[1].constraints_master, [low_priority, first, box_a_5, box_a_5_again, box_a_9, fixed_a].map(ConstraintRef::Contact));
    assert!([0, f9, f5, f0xf000, f7].iter().all(|&f| w.entities.bodies[f].constraints_master.is_empty()));
    // Each fixed body is the slave of its records, in the order they were added (`0x8E1391`); the
    // box's island counts all six (`+0x1C`).
    assert_eq!(w.entities.bodies[f5].constraints_slave, [box_a_5, box_a_5_again].map(ConstraintRef::Contact));
    assert_eq!(w.island(w.entities.bodies[1].island().unwrap()).num_constraints, 6);

    let id_of = |m: usize| ids.iter().find(|(x, _)| *x == m).unwrap().1;
    w.remove_contact_point(first, id_of(first), &mut NoListener);
    assert_eq!(w.entities.bodies[1].constraints_master, [low_priority, box_a_5, box_a_5_again, box_a_9, fixed_a].map(ConstraintRef::Contact));
    w.remove_contact_point(low_priority, id_of(low_priority), &mut NoListener);
    assert_eq!(w.entities.bodies[1].constraints_master, [box_a_5, box_a_5_again, box_a_9, fixed_a].map(ConstraintRef::Contact));
    // The slave list is swap-removed, the moved record taking the index (`0x8E0C43`–`0x8E0C77`).
    w.remove_contact_point(box_a_5, id_of(box_a_5), &mut NoListener);
    assert_eq!(w.entities.bodies[f5].constraints_slave, [box_a_5_again].map(ConstraintRef::Contact));
    assert_eq!(w.entities.managers[box_a_5_again].slave_index, 0);
    assert_eq!(w.island(w.entities.bodies[1].island().unwrap()).num_constraints, 3);
}

/// processContact's countdown: it fires and restarts from the smaller delay of the two bodies; the
/// ground's 0xFFFF against the box's 0 restarts it at 0 (fire every step); two 0xFFFF bodies count
/// down from 0xFFFF, as the winch capture's manager `0x1C8AA800` (`+0x12` = 0xFFB1, both bodies'
/// `+0x96` = 0xFFFF) shows.
#[test]
fn the_process_countdown_restarts_from_the_smaller_delay() {
    let (mut w, manager) = scene(HALF[1], [0.0; 4], 0.5, false);
    w.entities.process_contact(manager, 1, 0, &[]);
    assert_eq!(w.entities.managers[manager].skip_process_callbacks, 0);
    w.entities.bodies[1].process_contact_callback_delay = 0xFFFF;
    w.entities.process_contact(manager, 1, 0, &[]);
    assert_eq!(w.entities.managers[manager].skip_process_callbacks, 0xFFFF);
    for _ in 0..78 {
        w.entities.process_contact(manager, 1, 0, &[]);
    }
    assert_eq!(w.entities.managers[manager].skip_process_callbacks, 0xFFB1);
}

// ---- the island operations ---------------------------------------------------------------------

/// A hull cube of half side 0.5 and mass 100 at `at`, sampling for deactivation as a built body does
/// (setDeactivator with the constructor's uid 0xFFFFFFFF, `0x8D52D0`), outside the world.
fn cube(w: &mut HavokWorld, at: [f32; 3]) -> usize {
    let mut m = Motion::new([at[0], at[1], at[2], 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
    m.set_mass(100.0);
    m.set_inertia_local([100.0 / 6.0; 3]);
    let mut body = RigidBody::new(m, material(), 0xFFFF_FFFF, 0);
    body.set_deactivator(Deactivator::Spatial, None);
    w.create_entity(body, RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], [0.5; 3]))), 0, 3)
}

/// The fixed floor hull (top at y = 0), outside the world.
fn floor(w: &mut HavokWorld) -> usize {
    w.create_entity(RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(), 0xFFFF_FFFF, 0xFFFF), RootShape::Convex(floor_hull()), 0, 1)
}

fn island_of(w: &HavokWorld, e: usize) -> usize {
    w.entities.bodies[e].island().expect("the entity is in an island")
}

/// A listener that keeps what it was told, and when `veto` answers a deactivation by waking the
/// entity again (the game's link does, `0x41C270`).
#[derive(Default)]
struct Events {
    log: Vec<(&'static str, usize)>,
    veto: bool,
}

impl EntityListener for Events {
    fn entity_added(&mut self, _world: &mut HavokWorld, entity: usize) {
        self.log.push(("added", entity));
    }
    fn entity_removed(&mut self, _world: &mut HavokWorld, entity: usize) {
        self.log.push(("removed", entity));
    }
    fn entity_activated(&mut self, _world: &mut HavokWorld, entity: usize) {
        self.log.push(("activated", entity));
    }
    fn entity_deactivated(&mut self, world: &mut HavokWorld, entity: usize) {
        self.log.push(("deactivated", entity));
        if self.veto {
            world.activate(entity);
        }
    }
}

fn steps(w: &mut HavokWorld, l: &mut dyn EntityListener, n: usize) {
    for _ in 0..n {
        w.step(STEP, l, &mut |_, _, _| {});
    }
}

/// The single add with activation 0 (`FUN_008D65A0`, `0x6AF9A0`): each body gets the next uid, a
/// fixed body joins the fixed island, any other a new island of its own in the inactive array with
/// place and mark 0, its `+0x20` the array's size and its `+0x24` the uid's low byte; the time words
/// are +0.0, the record valid, and the listener hears the add. No retail gate for the course; the
/// captured never-woken islands show the result (`n9_islands_gate`).
#[test]
fn a_single_add_puts_each_body_asleep_in_its_own_island() {
    let mut w = world();
    let mut l = Events::default();
    let (g, a, b) = (floor(&mut w), cube(&mut w, [0.0, 5.0, 0.0]), cube(&mut w, [5.0, 5.0, 0.0]));
    for e in [g, a, b] {
        assert!(w.add_entity(e, DO_NOT_ACTIVATE, &mut l));
    }
    assert_eq!([g, a, b].map(|e| w.entities.bodies[e].uid), [0, 1, 2]);
    assert_eq!(w.island(w.fixed_island()).entities, [g]);
    assert!(w.active_islands().is_empty());
    assert_eq!(w.inactive_islands(), [island_of(&w, a), island_of(&w, b)]);
    for (k, e) in [a, b].into_iter().enumerate() {
        let isl = w.island(island_of(&w, e));
        assert_eq!((isl.entities.clone(), isl.storage_index, isl.split_counter, isl.flags26 & 0xF, isl.flags25), (vec![e], k as u16, w.entities.bodies[e].uid as u8, 0, 0));
        assert_eq!(isl.time_of_deactivation, -10.0);
        let m = &w.entities.bodies[e].motion;
        assert_eq!((m.com0[3].to_bits(), m.com1[3].to_bits()), (0, 0));
        assert!(w.narrowphase.body(e).entity_aabb.is_some_and(|r| !r.needs_update()));
    }
    assert_eq!(l.log, [("added", g), ("added", a), ("added", b)]);
    // Asleep, nothing is stepped: the cubes hang where they were added.
    steps(&mut w, &mut l, 30);
    assert_eq!(w.entities.bodies[a].motion.translation[1], 5.0);
}

/// The batch add with activation 0 (`FUN_008DA450`): every non-fixed body of the batch shares one
/// new island in the inactive array, in batch order, flagged for a split check, its `+0x24` the low
/// byte of its first entity's uid; every body's bounding-volume record is the invalid one. No retail
/// gate for the course; the winch capture's nine never-woken batch islands show the result.
#[test]
fn a_batch_add_shares_one_sleeping_island() {
    let mut w = world();
    let mut l = Events::default();
    let (a, g, b, c) = (cube(&mut w, [0.0, 5.0, 0.0]), floor(&mut w), cube(&mut w, [5.0, 5.0, 0.0]), cube(&mut w, [-5.0, 5.0, 0.0]));
    assert!(w.add_entities(&[a, g, b, c], DO_NOT_ACTIVATE, &mut l));
    assert_eq!([a, g, b, c].map(|e| w.entities.bodies[e].uid), [0, 1, 2, 3]);
    let isl = w.island(island_of(&w, a));
    assert_eq!(w.inactive_islands(), [island_of(&w, a)]);
    assert_eq!((isl.entities.clone(), isl.storage_index, isl.split_counter, isl.flags26 & 0xF, isl.flags25 & 3), (vec![a, b, c], 0, 0, 0, 1));
    assert_eq!(w.island(w.fixed_island()).entities, [g]);
    assert!([a, g, b, c].iter().all(|&e| w.narrowphase.body(e).entity_aabb.is_none_or(|r| r.needs_update())));
    assert_eq!(l.log, [("added", a), ("added", g), ("added", b), ("added", c)]);
}

/// Two overlapping bodies added one after the other, asleep: the second add's pair (new, old) is
/// processed under the add's lock, so the merge is queued (operation 0x0C) while the entry goes on
/// the new body's track; the add's unlock runs the merge: with one entity each, X = the new body's
/// island has the higher index, so the old body's island survives; its entities are (old, new) and
/// the entry is on its track; both were asleep, so nothing is woken. The winch capture's inactive[30]
/// (uids 0xEB13, 0xEB14, its entry's A the higher uid) has this form. No retail gate for the course.
#[test]
fn a_pair_found_by_an_add_merges_when_the_add_unlocks() {
    let mut w = world();
    let mut l = Events::default();
    let (old, new) = (cube(&mut w, [0.0, 5.0, 0.0]), cube(&mut w, [0.6, 5.0, 0.0]));
    w.add_entity(old, DO_NOT_ACTIVATE, &mut l);
    let survivor = island_of(&w, old);
    w.add_entity(new, DO_NOT_ACTIVATE, &mut l);
    assert!(!w.is_locked() && w.pending_operations() == 0);
    assert_eq!(w.inactive_islands(), [survivor]);
    assert!(w.active_islands().is_empty());
    assert_eq!(w.island(survivor).entities, [old, new]);
    assert_eq!((w.entities.bodies[new].island(), w.entities.bodies[new].storage_index()), (Some(survivor), 1));
    assert_eq!(entry_bodies(&w.island(survivor).track), [(new, old)]);
    assert_eq!(l.log, [("added", old), ("added", new)]);
}

/// A sleeping island that an active one is merged with is woken inside the merge (`0x6B12BC`–
/// `0x6B12E6` → `0x6B1D80`): it moves to the active array, its bodies' inactive counts restart, the
/// activation listeners hear each of its entities, and the merged island is active and marked. No
/// retail gate: no capture holds a merge in progress.
#[test]
fn a_merge_with_an_active_island_wakes_the_sleeping_one() {
    let mut w = world();
    let mut l = Events::default();
    let (awake, s1, s2) = (cube(&mut w, [0.0, 5.0, 0.0]), cube(&mut w, [5.0, 5.0, 0.0]), cube(&mut w, [5.6, 5.0, 0.0]));
    w.add_entity(awake, ACTIVATE, &mut l);
    w.add_entity(s1, DO_NOT_ACTIVATE, &mut l);
    w.add_entity(s2, DO_NOT_ACTIVATE, &mut l);
    let sleeping = island_of(&w, s1);
    assert_eq!((w.island(sleeping).entities.clone(), w.inactive_islands().to_vec()), (vec![s1, s2], vec![sleeping]));
    w.entities.bodies[s1].motion.deactivation_num_inactive_frames = [7, 7];
    l.log.clear();
    let active = island_of(&w, awake);
    // The sleeping island holds more entities: it survives, and is woken first.
    assert_eq!(w.merge_islands(active, sleeping, &mut l), sleeping);
    assert_eq!((w.active_islands().to_vec(), w.inactive_islands().is_empty()), (vec![sleeping], true));
    let isl = w.island(sleeping);
    assert_eq!((isl.entities.clone(), isl.flags26 & 0xF, isl.storage_index), (vec![s1, s2, awake], 5, 0));
    assert_eq!(w.entities.bodies[s1].motion.deactivation_num_inactive_frames.map(|c| c & 0x3FFF), [0, 0]);
    assert_eq!(l.log, [("activated", s1), ("activated", s2)]);
}

/// A body awake and moving toward a sleeping one: the step whose broadphase update first overlaps
/// them defers the pair (two non-fixed bodies in different islands, `0x8F70C9`); the finish merges
/// the islands directly (`0x8F7D2F`), which wakes the sleeping body, then makes the agent and
/// collides it. From then on one active island holds both, and the pushed body moves. No retail gate:
/// no capture holds a contact between two non-fixed bodies in an active island.
#[test]
fn a_moving_body_wakes_the_sleeping_body_it_reaches() {
    let mut w = world();
    let mut l = Events::default();
    let g = floor(&mut w);
    let (mover, sleeper) = (cube(&mut w, [-3.0, 0.5, 0.0]), cube(&mut w, [0.0, 0.5, 0.0]));
    w.add_entity(g, ACTIVATE, &mut l);
    w.add_entity(mover, ACTIVATE, &mut l);
    w.add_entity(sleeper, DO_NOT_ACTIVATE, &mut l);
    w.entities.bodies[mover].motion.set_linear_velocity([6.0, 0.0, 0.0, 0.0]);
    let (of_mover, of_sleeper) = (island_of(&w, mover), island_of(&w, sleeper));
    assert_eq!((w.active_islands().to_vec(), w.inactive_islands().to_vec()), (vec![of_mover], vec![of_sleeper]));
    l.log.clear();
    let mut merged_at = None;
    for n in 0..120 {
        w.step(STEP, &mut l, &mut |_, _, _| {});
        if merged_at.is_none() && island_of(&w, mover) == island_of(&w, sleeper) {
            merged_at = Some(n);
            assert!(!w.is_locked());
            let isl = w.island(island_of(&w, mover));
            // Equal counts: the first argument's island, the lower uid's (the mover, added first), is
            // in the active array at index 0 and the sleeper's in the inactive one at 0: X survives.
            assert_eq!((isl.entities.clone(), isl.flags26 & 0xF), (vec![mover, sleeper], 5));
            assert_eq!(l.log, [("activated", sleeper)]);
            assert_eq!(w.entry_kind(mover, sleeper), (4, 10));
            assert_eq!(w.entities.bodies[sleeper].motion.translation[0], 0.0, "the sleeper has not moved before the merge");
        }
    }
    assert!(merged_at.is_some(), "the mover never reached the sleeper: {:?}", w.entities.bodies[mover].motion.translation);
    assert!(w.entities.bodies[sleeper].motion.translation[0] > 0.05, "the sleeper was pushed: {:?}", w.entities.bodies[sleeper].motion.translation);
}

/// A body at rest on the floor is put to sleep: once every body of the island counts more than 5
/// inactive samples, the broadphase job asks for the deactivation (`0x8FE323`), and the next
/// stepBegin's cleanup moves the island to the inactive array, stamps its `+0x44` with that step's
/// start, collapses the motion state there and zeroes both velocities (`0x6B1F00`); the listener
/// hears it. Waking it (`FUN_008DDA50`) marks the island, and the next stepBegin moves it back, the
/// time words +0.0 and the counts 0 (`0x6B1D80`). No retail gate for the course; the winch capture's
/// 25 timer-deactivated bodies show the sleeping state (`n9_islands_gate`).
#[test]
fn a_resting_body_goes_to_sleep_and_wakes_when_activated() {
    let mut w = world();
    let mut l = Events::default();
    let (g, a) = (floor(&mut w), cube(&mut w, [0.0, 0.52, 0.0]));
    w.add_entity(g, ACTIVATE, &mut l);
    w.add_entity(a, ACTIVATE, &mut l);
    let island = island_of(&w, a);
    l.log.clear();
    let mut slept_at = None;
    for n in 0..600 {
        let start = w.world.current_psi_time;
        w.step(STEP, &mut l, &mut |_, _, _| {});
        if !w.island(island).is_active() {
            slept_at = Some((n, start));
            break;
        }
    }
    let (n, start) = slept_at.expect("the resting cube never slept");
    assert!(n > 30, "asleep after {n} steps");
    assert_eq!((w.active_islands().is_empty(), w.inactive_islands().to_vec()), (true, vec![island]));
    let isl = w.island(island);
    assert_eq!((isl.flags26 & 0xF, isl.time_of_deactivation.to_bits()), (0, start.to_bits()));
    let m = &w.entities.bodies[a].motion;
    assert_eq!((m.linear_velocity, m.angular_velocity), ([0.0; 4], [0.0; 4]));
    assert_eq!((m.com0, m.rot0, m.com0[3].to_bits(), m.com1[3].to_bits()), ([m.com1[0], m.com1[1], m.com1[2], start], m.rot1, start.to_bits(), 0));
    assert_eq!(l.log, [("deactivated", a)]);
    assert_eq!(w.entry_kind(a, g), (4, 10), "a sleeping body keeps its agent entry");
    // Asleep it is not stepped.
    let at = w.entities.bodies[a].motion.translation;
    steps(&mut w, &mut l, 10);
    assert_eq!(w.entities.bodies[a].motion.translation, at);

    l.log.clear();
    w.activate(a);
    assert_eq!((w.island(island).flags26 & 0xF, w.dirty_islands().to_vec()), (4, vec![Some(island)]), "marked, still in the inactive array");
    w.step(STEP, &mut l, &mut |_, _, _| {});
    assert_eq!((w.active_islands().to_vec(), w.island(island).flags26 & 0xF, w.dirty_islands().is_empty()), (vec![island], 5, true));
    assert_eq!(l.log, [("activated", a)]);
}

/// The veto: a deactivation listener that wakes its entity (the game's link when an action says it
/// may not sleep, `0x41C270`) puts the island back on the dirty list; the same cleanup takes it
/// again and activates it (`0x248A400`'s loop), so after the stepBegin the island is active, with
/// the velocities the sleep zeroed. No retail gate: a vetoed sleep leaves nothing a snapshot can
/// tell from a body that never slept.
#[test]
fn a_vetoed_sleep_is_undone_in_the_same_cleanup() {
    let mut w = world();
    let mut l = Events { veto: true, ..Events::default() };
    let (g, a) = (floor(&mut w), cube(&mut w, [0.0, 0.52, 0.0]));
    w.add_entity(g, ACTIVATE, &mut l);
    w.add_entity(a, ACTIVATE, &mut l);
    let island = island_of(&w, a);
    l.log.clear();
    for _ in 0..600 {
        w.step(STEP, &mut l, &mut |_, _, _| {});
        assert!(w.island(island).is_active(), "a vetoed island is active after every step");
        if !l.log.is_empty() {
            break;
        }
    }
    assert_eq!(l.log, [("deactivated", a), ("activated", a)]);
    assert_eq!((w.active_islands().to_vec(), w.inactive_islands().is_empty(), w.island(island).flags26 & 0xF), (vec![island], true, 5));
}

/// The split: three cubes resting apart on the floor, added in one batch as an active island, are
/// solved as one island until the island's counter passes a multiple of 8 with the split request set
/// (`0x9002CC`–`0x900330`); the integrate job then splits it (`FUN_008FE740`): the first group keeps
/// the island, the others get islands appended to the active array at the parent's broadphase job
/// and sorted by first-entity uid at the finish; each cube's entry with the floor follows its cube.
/// No retail gate: no capture holds a split in progress.
#[test]
fn a_batch_island_of_separate_bodies_splits_on_its_eighth_count() {
    let mut w = world();
    let mut l = Events::default();
    let g = floor(&mut w);
    w.add_entity(g, ACTIVATE, &mut l);
    let cubes = [cube(&mut w, [-4.0, 0.52, 0.0]), cube(&mut w, [0.0, 0.52, 0.0]), cube(&mut w, [4.0, 0.52, 0.0])];
    w.add_entities(&cubes, ACTIVATE, &mut l);
    let parent = island_of(&w, cubes[0]);
    assert_eq!((w.island(parent).entities.clone(), w.island(parent).flags25 & 3), (cubes.to_vec(), 1));
    let mut split_at = None;
    for n in 0..16 {
        w.step(STEP, &mut l, &mut |_, _, _| {});
        if w.active_islands().len() == 3 {
            split_at = Some(n);
            break;
        }
        assert_eq!(w.active_islands(), [parent]);
    }
    // The island's counter starts at the low byte of its first entity's uid (1) and the job adds 1
    // before the test: the eighth count is the seventh step.
    assert_eq!(split_at, Some(6));
    let islands: Vec<usize> = cubes.iter().map(|&c| island_of(&w, c)).collect();
    assert_eq!(w.active_islands(), &islands[..]);
    assert_eq!(islands[0], parent);
    for (k, &c) in cubes.iter().enumerate() {
        let isl = w.island(islands[k]);
        assert_eq!((isl.entities.clone(), isl.storage_index, isl.flags25 & 3, isl.flags26 & 0xF), (vec![c], k as u16, 0, 5));
        assert_eq!(entry_bodies(&isl.track).len(), 1);
        assert_eq!(w.entities.bodies[c].storage_index(), 0);
    }
    assert_eq!([1, 2].map(|k| w.island(islands[k]).split_counter), [1u8, 2].map(|k| w.island(parent).split_counter.wrapping_add(k)));
}

/// The removal wakes nothing (`FUN_008D75D0`): the floor taken from under a sleeping cube ends
/// their agent entry and deletes its manager, whose constraint leaves the cube's island with the
/// split request; the cube stays in the inactive array at zero velocity. Removing the cube then
/// deletes its emptied island. No retail gate: the captures hold no removal in progress.
#[test]
fn removing_the_floor_under_a_sleeping_body_does_not_wake_it() {
    let mut w = world();
    let mut l = Events::default();
    let (g, a) = (floor(&mut w), cube(&mut w, [0.0, 0.52, 0.0]));
    w.add_entity(g, ACTIVATE, &mut l);
    w.add_entity(a, ACTIVATE, &mut l);
    let island = island_of(&w, a);
    for _ in 0..600 {
        w.step(STEP, &mut l, &mut |_, _, _| {});
        if !w.island(island).is_active() {
            break;
        }
    }
    assert!(!w.island(island).is_active());
    let manager = w.entry_manager(a, g);
    assert!(w.entities.managers[manager].atom.num_contact_points() > 0 && w.island(island).num_constraints == 1);
    l.log.clear();
    assert!(w.remove_entity(g, &mut l));
    assert_eq!(l.log, [("removed", g)]);
    assert!(!w.entities.bodies[g].in_world() && w.entities.bodies[g].island().is_none());
    assert!(w.island(w.fixed_island()).entities.is_empty());
    let isl = w.island(island);
    assert_eq!((isl.track.len(), isl.num_constraints, isl.flags25 & 3, isl.flags26 & 0xF), (0, 0, 1, 0));
    assert!(w.entities.managers.get(manager).is_none());
    assert_eq!((w.inactive_islands().to_vec(), w.dirty_islands().is_empty()), (vec![island], true));
    assert!(w.entities.bodies[a].constraints_master().is_empty());
    // Asleep over nothing, the cube does not fall.
    let at = w.entities.bodies[a].motion.translation;
    steps(&mut w, &mut l, 30);
    assert_eq!(w.entities.bodies[a].motion.translation, at);

    assert!(w.remove_entity(a, &mut l));
    assert!(w.inactive_islands().is_empty() && w.active_islands().is_empty());
    assert!(!w.broadphase().contains(BroadphaseHandle::Entity(a)) && !w.broadphase().contains(BroadphaseHandle::Entity(g)));
    w.release_entity(a);
    w.release_entity(g);
    assert!(w.entities.bodies.is_empty());
}

/// An add called under the world lock (here from an entity-added listener) is queued as operation 1
/// and runs when the lock is released, after the merges the first add's pairs queued, in queue
/// order; an action added under the lock is queued as operation 0x0A and lands on the island its
/// entity is in by then. No retail gate: both captures hold an empty queue.
#[test]
fn operations_under_the_lock_run_in_order_when_it_is_released() {
    struct AddsMore {
        more: Option<usize>,
        action: usize,
        seen_locked: bool,
    }
    impl EntityListener for AddsMore {
        fn entity_added(&mut self, world: &mut HavokWorld, entity: usize) {
            self.seen_locked |= world.is_locked();
            if let Some(more) = self.more.take() {
                assert!(!world.add_entity(more, DO_NOT_ACTIVATE, self), "an add under the lock is queued");
                assert!(!world.add_action(self.action, self), "an action added under the lock is queued");
                assert_eq!(world.pending_operations(), 3, "the merge of the pair, the add and the action");
                assert!(!world.entities.bodies[more].in_world() && !world.action(self.action).in_world());
                let _ = entity;
            }
        }
        fn entity_removed(&mut self, _world: &mut HavokWorld, _entity: usize) {}
        fn entity_activated(&mut self, _world: &mut HavokWorld, _entity: usize) {}
        fn entity_deactivated(&mut self, _world: &mut HavokWorld, _entity: usize) {}
    }
    let mut w = world();
    let (first, second, third) = (cube(&mut w, [0.0, 5.0, 0.0]), cube(&mut w, [0.6, 5.0, 0.0]), cube(&mut w, [9.0, 5.0, 0.0]));
    w.add_entity(first, DO_NOT_ACTIVATE, &mut NoListener);
    let action = w.create_action(vec![second]);
    let mut l = AddsMore { more: Some(third), action, seen_locked: false };
    assert!(w.add_entity(second, DO_NOT_ACTIVATE, &mut l));
    assert!(l.seen_locked && !w.is_locked() && w.pending_operations() == 0);
    // The merge ran first: `second` is in `first`'s island when its action is added.
    let merged = island_of(&w, first);
    assert_eq!(w.island(merged).entities, [first, second]);
    assert_eq!((w.action(action).in_world(), w.action(action).island(), w.island(merged).actions.clone()), (true, Some(merged), vec![Some(action)]));
    assert!(w.entities.bodies[third].in_world());
    assert_eq!(w.inactive_islands(), [merged, island_of(&w, third)]);
    assert_eq!([first, second, third].map(|e| w.entities.bodies[e].uid), [0, 1, 2]);
}

/// The merges queued during a step are deferred (`0x8F86AB`) and run at the finish's unlock in the
/// order of the quicksort `0x93FBF0` on (index of A's island, index of B's island) (`0x8F84D0`), not
/// in the order they were queued. Here three constraints between bodies of different islands get
/// their first point under the step's lock in the order (c4, c5), (c0, c1), (c2, c3)
/// (`FUN_008E1030` asks for each merge at `0x8E10BD`); the sorted order merges (c0, c1) first, whose
/// swap-with-last moves c5's island to index 1, so that (c4, c5), last, finds c5's island at the
/// lower index and keeps it. In queue order c4's island would survive. No retail gate: both
/// captures hold an empty queue.
#[test]
fn deferred_merges_run_sorted_at_the_finish() {
    let mut w = world();
    let c: Vec<usize> = (0..6).map(|k| cube(&mut w, [4.0 * k as f32 - 10.0, 5.0, 0.0])).collect();
    for &e in &c {
        w.add_entity(e, ACTIVATE, &mut NoListener);
    }
    let islands: Vec<usize> = c.iter().map(|&e| island_of(&w, e)).collect();
    assert_eq!(w.active_islands(), &islands[..]);
    let managers = [(4, 5), (0, 1), (2, 3)].map(|(a, b)| (w.entities.create_contact_manager(c[a], c[b], 1), c[a]));
    let step = w.step_begin(STEP, &mut NoListener);
    w.apply_actions(&step, &mut |_, _, _| {});
    let point = ContactPoint { position: [0.0; 4], separating_normal: [0.0, 1.0, 0.0, 0.0] };
    for (m, a) in managers {
        w.add_contact_point(m, a, point, &mut NoListener).unwrap();
    }
    assert_eq!((w.active_islands(), w.pending_operations()), (&islands[..], 3));
    w.step_finish(&mut NoListener);
    assert_eq!(w.pending_operations(), 0);
    assert_eq!(w.active_islands(), [islands[0], islands[5], islands[2]]);
    assert_eq!([islands[0], islands[5], islands[2]].map(|i| w.island(i).entities.clone()), [vec![c[0], c[1]], vec![c[5], c[4]], vec![c[2], c[3]]]);
    assert_eq!([islands[0], islands[5], islands[2]].map(|i| w.island(i).num_constraints), [1, 1, 1]);
    assert!(managers.iter().all(|&(m, a)| w.entities.managers[m].island == w.entities.bodies[a].island()));
}

/// Caching phantoms in the world through the typed pair dispatch: added, a capsule phantom caches an
/// agent with the fixed box it overlaps (agent2 #29, capsule vs convex vertices) and nothing with the
/// box's side of the pair; a second phantom over the first caches both, and the first caches it (#38);
/// moved away by setPosition the first drops both and the second drops it; removed, the second leaves
/// `+0xE4` by swap-with-last and is deleted with its last reference. No exe gate: the captures hold no
/// operation's before and after (the census gate in `phantom.rs` checks the resulting sets).
#[test]
fn phantoms_cache_their_overlaps_through_the_pair_dispatch() {
    use super::phantom::{CachingShapePhantom, CollisionDetail};
    use super::shape::{CapsuleShape, SHAPE_CAPSULE, SHAPE_CONVEX_VERTICES};
    let mut w = world();
    let ground = w.create_entity(RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(), 2, 0xFFFF), RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], HALF))), 0x000B_0003, 1);
    assert!(w.add_entity(ground, DO_NOT_ACTIVATE, &mut NoListener));
    let capsule = || RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.4, vertex_a: [0.0, 1.4, 0.0, 0.4], vertex_b: [0.0, 0.4, 0.0, 0.4] }));
    let at = |x: f32, y: f32, z: f32| [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, x, y, z, 0.0];
    let p = w.create_phantom(CachingShapePhantom::new(capsule(), &at(0.0, 0.3, 0.0), 0x0063_0015));
    assert!(w.add_phantom(p, &mut NoListener));
    let (g, ph) = (BroadphaseHandle::Entity(ground), BroadphaseHandle::Phantom(p));
    assert_eq!(w.phantom(p).collision_details(), [CollisionDetail { agent2_type: super::dispatch::agent2_type(SHAPE_CAPSULE, SHAPE_CONVEX_VERTICES), collidable: g }]);
    assert_eq!(w.world_phantoms(), [p]);
    let q = w.create_phantom(CachingShapePhantom::new(capsule(), &at(0.2, 0.3, 0.1), 0x0064_0015));
    assert!(w.add_phantom(q, &mut NoListener));
    let qh = BroadphaseHandle::Phantom(q);
    assert_eq!(w.phantom(q).collision_details().iter().map(|d| d.collidable).collect::<Vec<_>>(), [g, ph]);
    assert_eq!(w.phantom(p).collision_details().iter().map(|d| (d.collidable, d.agent2_type)).collect::<Vec<_>>(), [(g, 29), (qh, 38)]);
    w.set_phantom_position(p, [100.0, 0.3, 0.0, 0.0], 0.0, &mut NoListener);
    assert!(w.phantom(p).collision_details().is_empty());
    assert_eq!(w.phantom(q).collision_details().iter().map(|d| d.collidable).collect::<Vec<_>>(), [g]);
    assert!(w.remove_phantom(q, &mut NoListener));
    assert_eq!(w.world_phantoms(), [p]);
    assert!(!w.broadphase().contains(qh) && w.broadphase().contains(ph));
    w.release_phantom(q);
    assert!(w.phantoms.get(q).is_none());
}

/// updateCollisionFilterOnPhantom `0x8D9DA0`. A phantom whose filter info changed is re-filtered
/// against the collidables its node overlaps (`0x8D6010`, x360 `FUN_82621950`), and the other
/// phantom's side follows. Each step is checked against the captured layer table:
///
/// - Layer 25 (row `0x28E00B03`) drops the layer-3 ground and keeps the layer-21 phantom.
/// - Layer 28 (row `0x108124FF`) takes the ground back and drops the phantom on both sides.
/// - The other phantom's system group drops it again, whatever the layers.
/// - Layer 21, group 0 takes everything back, in re-query order.
/// - Under the world lock the update is queued (operation 0x13) and runs at the unlock.
///
/// No exe gate: the captures hold no update's before and after.
#[test]
fn a_phantoms_new_filter_info_refilters_its_overlaps() {
    use super::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
    use super::phantom::CachingShapePhantom;
    use super::shape::CapsuleShape;
    let filter = GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE };
    let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), filter, Broadphase::opening_level());
    let ground = w.create_entity(RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(), 2, 0xFFFF), RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], HALF))), 0x000B_0003, 1);
    assert!(w.add_entity(ground, DO_NOT_ACTIVATE, &mut NoListener));
    let capsule = || RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.4, vertex_a: [0.0, 1.4, 0.0, 0.4], vertex_b: [0.0, 0.4, 0.0, 0.4] }));
    let at = |x: f32, y: f32, z: f32| [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, x, y, z, 0.0];
    let p = w.create_phantom(CachingShapePhantom::new(capsule(), &at(0.0, 0.3, 0.0), 0x0063_0015));
    assert!(w.add_phantom(p, &mut NoListener));
    let q = w.create_phantom(CachingShapePhantom::new(capsule(), &at(0.2, 0.3, 0.1), 0x0064_0015));
    assert!(w.add_phantom(q, &mut NoListener));
    let (g, ph, qh) = (BroadphaseHandle::Entity(ground), BroadphaseHandle::Phantom(p), BroadphaseHandle::Phantom(q));
    let cached = |w: &HavokWorld, x: usize| w.phantom(x).collision_details().iter().map(|d| d.collidable).collect::<Vec<_>>();
    assert_eq!((cached(&w, p), cached(&w, q)), (vec![g, qh], vec![g, ph]));

    w.set_phantom_filter_info(p, 0x0000_0019);
    assert_eq!((w.is_locked(), w.broadphase().requery(ph)), (false, vec![(ph, g), (ph, qh)]));
    w.update_collision_filter_on_phantom(p, true, &mut NoListener);
    assert_eq!((cached(&w, p), cached(&w, q)), (vec![qh], vec![g, ph]));

    w.set_phantom_filter_info(p, 0x0000_001C);
    w.update_collision_filter_on_phantom(p, true, &mut NoListener);
    assert_eq!((cached(&w, p), cached(&w, q)), (vec![g], vec![g]));

    w.set_phantom_filter_info(p, 0x0064_0015);
    w.update_collision_filter_on_phantom(p, true, &mut NoListener);
    assert_eq!((cached(&w, p), cached(&w, q)), (vec![g], vec![g]));

    w.set_phantom_filter_info(p, 0x0000_0015);
    w.update_collision_filter_on_phantom(p, true, &mut NoListener);
    assert_eq!((cached(&w, p), cached(&w, q)), (vec![g, qh], vec![g, ph]));

    let step = w.step_begin(STEP, &mut NoListener);
    w.apply_actions(&step, &mut |_, _, _| {});
    w.set_phantom_filter_info(p, 0x0000_0019);
    w.update_collision_filter_on_phantom(p, false, &mut NoListener);
    assert_eq!((w.pending_operations(), w.phantom(p).references(), cached(&w, p)), (1, 3, vec![g, qh]));
    w.step_finish(&mut NoListener);
    assert_eq!((w.pending_operations(), w.phantom(p).references(), cached(&w, p)), (0, 2, vec![qh]));
}

/// updateCollisionFilterOnEntity `0x8D9FE0(entity, 0, 1)` on a body resting on the ground (the winch's call after
/// each filter store): a layer the ground's refuses destroys the pair's agent; the old layer back, the re-query's
/// pair makes it again; a phantom overlapping the body is re-filtered too; under the world lock the update is queued
/// (operation 0x12) and runs at the unlock. No exe gate: the captures hold no update's before and after.
#[test]
fn an_entitys_new_filter_info_refilters_its_agents() {
    use super::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
    use super::phantom::CachingShapePhantom;
    use super::shape::CapsuleShape;
    let filter = GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE };
    let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), filter, Broadphase::opening_level());
    let ground = w.create_entity(RigidBody::new(Motion::new_fixed([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material(), 2, 0xFFFF), RootShape::Convex(Convex::Vertices(box_hull([0.0; 3], HALF))), 0x000B_0003, 1);
    assert!(w.add_entity(ground, DO_NOT_ACTIVATE, &mut NoListener));
    let c = cube(&mut w, [0.0, 0.95, 0.0]);
    w.set_entity_filter_info(c, 0x0063_0015);
    assert!(w.add_entity(c, DO_NOT_ACTIVATE, &mut NoListener));
    assert!(w.narrowphase.find_entry(c, ground).is_some(), "the add's pair made the agent");
    let at = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.6, 0.0, 0.0];
    let p = w.create_phantom(CachingShapePhantom::new(RootShape::Convex(Convex::Capsule(CapsuleShape { radius: 0.4, vertex_a: [0.0, 0.4, 0.0, 0.4], vertex_b: [0.0, -0.4, 0.0, 0.4] })), &at, 0x0064_0015));
    assert!(w.add_phantom(p, &mut NoListener));
    let cached = |w: &HavokWorld| w.phantom(p).collision_details().iter().map(|d| d.collidable).collect::<Vec<_>>();
    let ce = BroadphaseHandle::Entity(c);
    assert!(cached(&w).contains(&ce));

    w.set_entity_filter_info(c, 0x0000_0019);
    w.update_collision_filter_on_entity(c, true, true, &mut NoListener);
    assert!(w.narrowphase.find_entry(c, ground).is_none(), "the refused pair's agent is destroyed");
    assert!(cached(&w).contains(&ce), "layer 0x19 keeps the phantom's layer 0x15");

    w.set_entity_filter_info(c, 0x0063_0015);
    w.update_collision_filter_on_entity(c, true, true, &mut NoListener);
    assert!(w.narrowphase.find_entry(c, ground).is_some(), "the re-query's pair makes the agent again");
    assert!(cached(&w).contains(&ce));

    let step = w.step_begin(STEP, &mut NoListener);
    w.apply_actions(&step, &mut |_, _, _| {});
    let refs = w.entities.bodies[c].references;
    w.set_entity_filter_info(c, 0x0000_0019);
    w.update_collision_filter_on_entity(c, true, true, &mut NoListener);
    assert_eq!((w.pending_operations(), w.entities.bodies[c].references), (1, refs + 1), "queued under the lock");
    w.step_finish(&mut NoListener);
    assert_eq!((w.pending_operations(), w.entities.bodies[c].references), (0, refs));
    assert!(w.narrowphase.find_entry(c, ground).is_none());
}
