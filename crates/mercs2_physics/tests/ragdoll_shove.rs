//! The RagdollController's shove (`0x6920B0`) on a person of the shipped template standing on the opening level's ground
//! plate: the widest a joint opens in the second after it, and how fast his hips go, for each body the point may be nearest to
//! and for the solver's steps per frame.

mod construction;

use mercs2_core::glam::Vec3;
use mercs2_physics::hkp::broadphase::Broadphase;
use mercs2_physics::hkp::input::{CollisionInput, QualityInputs};
use mercs2_physics::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
use mercs2_physics::hkp::ragdoll::{RagdollInstance, RagdollTemplate, RAGDOLL_MODEL};
use mercs2_physics::hkp::shape::{BoxShape, Convex, RootShape};
use mercs2_physics::hkp::{HavokWorld, Material, Motion, NoListener, RigidBody, World, ACTIVATE};

/// `[0x00DF9F04]`, `[0x00B92B58]`, `[0x00BCDB94]`: the nearest body's share, a shove's part a body takes for each kilogram, its most.
const NEAREST_SHARE: f32 = 3.0;
const SHOVE_PER_MASS: f32 = 0.1;
const SHOVE_MOST_PER_MASS: f32 = 150.0;

fn world_with_person() -> (HavokWorld, RagdollInstance) {
    let (mut file, archive) = construction::open_wad();
    let template = RagdollTemplate::build(&construction::model(&mut file, &archive, RAGDOLL_MODEL)).unwrap_or_else(|e| panic!("{e}"));
    let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, Broadphase::opening_level());
    let material = Material { response_type: 1, friction: 0.5, restitution: 0.0 };
    let plate = RootShape::Convex(Convex::Box(BoxShape::new([40.0, 1.0, 40.0, 0.0], 0.05)));
    let ground = w.create_entity(RigidBody::new(Motion::new_fixed([0.0, -1.05, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, u32::MAX, 0xFFFF), plate, 1, 1);
    w.add_entity(ground, ACTIVATE, &mut NoListener);
    let mut p = template.instance(&mut w);
    p.add(&mut w, &mut NoListener);
    (w, p)
}

/// The shove: `impulse` of the controller, every body a share of it by its distance from `near`.
fn shove(w: &mut HavokWorld, p: &RagdollInstance, near: usize, impulse: Vec3) {
    let at: Vec<Vec3> = p.bodies.iter().map(|&b| w.motion(b).center_of_mass()).collect();
    for (k, &b) in p.bodies.iter().enumerate() {
        let share = if k == near { NEAREST_SHARE } else { (0.5 * (2.0 - at[k].distance(at[near]))).clamp(0.25, 1.0).powi(2) };
        w.activate(b);
        let m = w.motion_mut(b);
        let mass = m.mass();
        let j = (impulse * share * SHOVE_PER_MASS * mass).clamp_length_max(SHOVE_MOST_PER_MASS * mass);
        let point = (at[k] + at[near]) * 0.5;
        m.apply_point_impulse([j.x, j.y, j.z, 0.0], [point.x, point.y, point.z, 0.0]);
    }
}

/// One shove, then `steps` of `dt`; the widest gap and the fastest hips.
fn run(near: usize, steps: usize, dt: f32, split: usize) -> (f32, f32) {
    let (mut w, p) = world_with_person();
    for _ in 0..30 {
        w.step(1.0 / 60.0, &mut NoListener, &mut |_, _, _| {});
    }
    let dir = Vec3::new(0.0, 0.7071, 0.7071).normalize();
    for part in 0..split {
        shove(&mut w, &p, near, dir * 120.0 / split as f32);
        if part + 1 < split {
            w.step(dt, &mut NoListener, &mut |_, _, _| {});
        }
    }
    let (mut gap, mut fast) = (0.0f32, 0.0f32);
    for _ in 0..steps {
        w.step(dt, &mut NoListener, &mut |_, _, _| {});
        gap = gap.max(p.largest_gap(&w));
        fast = fast.max(w.motion(p.bodies[0]).linear_velocity().length());
    }
    (gap, fast)
}

/// A shove of 120 (the most `0x6919A0` gives, what a blast's frag does at any range) opens a joint by the speed the bodies leave each
/// other at, over the length of the step that has not yet pulled them back: the widest gap halves when the steps do. For each body
/// the point may be nearest to, at the 1/60 s step of one substep and at 1/120 s (the two substeps of an 18 ms frame, `0x4036F0`).
#[test]
fn a_shoves_gap_is_the_step_length_times_the_bodies_relative_speed() {
    let names = ["hips", "spine", "l thigh", "r thigh", "r shin", "l shin", "chest", "head", "r bicep", "l bicep", "l forearm", "r forearm"];
    for near in 0..12 {
        let (coarse, fast) = run(near, 60, 1.0 / 60.0, 1);
        let (fine, _) = run(near, 120, 1.0 / 120.0, 1);
        println!("nearest {:9}: widest gap {coarse:.3} m at 1/60 s, {fine:.3} m at 1/120 s, fastest hips {fast:.1} m/s", names[near]);
        assert!(fine < coarse, "{}: {fine} m at 1/120 s is not under {coarse} m at 1/60 s", names[near]);
        assert!(coarse < 0.7, "{}: a joint opened {coarse} m", names[near]);
        assert!(fast < 50.0, "{}: the hips went {fast} m/s, past the 50 m/s the bodies are held to", names[near]);
    }
}
