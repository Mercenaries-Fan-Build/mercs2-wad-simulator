//! The person's ragdoll built from the shipped model `0xB9BAC8B5` against the template the game built from it
//! (`[0x1175070]`, capture `20261021_chris-jacobs-mid-mission`).

mod construction;

use mercs2_physics::hkp::ragdoll::{RagdollTemplate, RAGDOLL_MODEL};
use mercs2_physics::hkp::JointData;

fn words(s: &str) -> Vec<u32> {
    s.split(',').map(|w| u32::from_str_radix(w, 16).unwrap_or_else(|e| panic!("{w:?}: {e}"))).collect()
}

/// The largest difference in units of the last place between `got` and the captured words, 0 where both are tiny.
fn off(what: &str, got: &[f32], want: &[u32], worst: &mut Vec<(String, f32, f32)>) {
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        let w = f32::from_bits(*w);
        if g.to_bits() != w.to_bits() && !(*g == 0.0 && w == 0.0) {
            worst.push((format!("{what}[{i}]"), *g, w));
        }
    }
}

#[test]
fn the_ragdoll_template_is_the_captured_one() {
    let (mut file, archive) = construction::open_wad();
    let template = RagdollTemplate::build(&construction::model(&mut file, &archive, RAGDOLL_MODEL)).unwrap_or_else(|e| panic!("{e}"));
    let mut differences = Vec::new();
    let table = include_str!("../src/hkp/gate_data/joints/person_template.tsv");
    let rows: Vec<Vec<&str>> = table.lines().skip(2).map(|l| l.split('\t').collect()).collect();
    assert_eq!((template.bodies.len(), rows.len(), template.joints.len()), (12, 12, 11));
    for (k, (b, r)) in template.bodies.iter().zip(&rows).enumerate() {
        let m = &b.motion;
        assert_eq!((b.quality_type.to_string().as_str(), m.motion_type.to_string().as_str()), (r[1], r[4]), "body {k}");
        assert_eq!(format!("{:02X},{:02X}", m.max_linear_velocity, m.max_angular_velocity), r[8], "body {k}");
        off(&format!("body {k} penetration"), &[b.allowed_penetration_depth], &words(r[2]), &mut differences);
        off(&format!("body {k} friction"), &[b.friction], &words(r[3]), &mut differences);
        let t = words(r[5]);
        for c in 0..3 {
            off(&format!("body {k} axis {c}"), &m.rotation[c][..3], &t[4 * c..4 * c + 3], &mut differences);
        }
        off(&format!("body {k} origin"), &m.translation[..3], &t[12..15], &mut differences);
        off(&format!("body {k} centre"), &m.com_local[..3], &words(r[6])[..3], &mut differences);
        off(&format!("body {k} radius, damping"), &[m.object_radius, m.linear_damping, m.angular_damping], &words(r[7]), &mut differences);
        off(&format!("body {k} inertia"), &m.inertia_and_mass_inv, &words(r[9]), &mut differences);
    }
    let joints: Vec<Vec<&str>> = include_str!("../src/hkp/gate_data/joints/data.tsv").lines().filter(|l| l.starts_with("MM:1EB8F")).map(|l| l.split('\t').collect()).collect();
    assert_eq!(joints.len(), 11);
    for (k, (j, r)) in template.joints.iter().zip(&joints).enumerate() {
        // The words from the object's +0x10.
        let w = words(r[2]);
        let at = |o: usize| (o - 0x10) / 4;
        let f = match &j.data {
            JointData::LimitedHinge(h) => {
                assert_eq!(r[1], "H", "joint {k}");
                off(&format!("joint {k} limit"), &[h.limit.min_angle, h.limit.max_angle, h.limit.tau], &w[at(0xC4)..], &mut differences);
                &h.frames
            }
            JointData::Ragdoll(g) => {
                assert_eq!(r[1], "R", "joint {k}");
                off(&format!("joint {k} twist"), &[g.twist.min_angle, g.twist.max_angle, g.twist.tau], &w[at(0x104)..], &mut differences);
                off(&format!("joint {k} cone"), &[g.cone.min_angle, g.cone.max_angle, g.cone.tau], &w[at(0x118)..], &mut differences);
                off(&format!("joint {k} plane"), &[g.plane.min_angle, g.plane.max_angle, g.plane.tau], &w[at(0x12C)..], &mut differences);
                &g.frames
            }
            JointData::RagdollLimits(_) => panic!("joint {k}: a limits-only data, which no joint of the person is built from"),
        };
        for (side, axes, pivot) in [(0x20, &f.axes_a, &f.pivot_a), (0x60, &f.axes_b, &f.pivot_b)] {
            for c in 0..3 {
                off(&format!("joint {k} +0x{:X}", side + 0x10 * c), &axes[c], &w[at(side + 0x10 * c)..], &mut differences);
            }
            off(&format!("joint {k} +0x{:X}", side + 0x30), pivot, &w[at(side + 0x30)..], &mut differences);
        }
    }
    // Every word is the capture's bit for bit but these: the left bicep's rotation (its record's quaternion goes through
    // D3DXQuaternionNormalize, whose reciprocal square root is the capturing CPU's: INFERRED), the forearm under it and
    // their joints, and the last bits of the pivots of joints 3, 4 and 10, which FUN_00889D10 rewrites by an order of
    // operations that is not read.
    let named = ["body 9 axis", "body 10 axis", "body 10 origin", "joint 3 +0x90", "joint 4 +0x90", "joint 8 +0x", "joint 9 +0x", "joint 10 +0x90"];
    for (what, got, want) in &differences {
        assert!(named.iter().any(|n| what.starts_with(n)) && (got - want).abs() < 1.0e-6, "{what}: {got:?} for {want:?} ({:e})", got - want);
    }
}

/// Ten people of the shipped template, upright and turned each their own way, let go limp a hand over the opening level's
/// ground plate: every joint stays within 8 cm, all are down and asleep within a minute, and a person taken out leaves nothing behind.
#[test]
fn ten_people_fall_and_sleep() {
    use mercs2_physics::hkp::broadphase::Broadphase;
    use mercs2_physics::hkp::narrowphase::{GroupFilter, OPENING_LEVEL_LAYER_TABLE};
    use mercs2_physics::hkp::input::{CollisionInput, QualityInputs};
    use mercs2_physics::hkp::shape::{BoxShape, Convex, RootShape};
    use mercs2_physics::hkp::{HavokWorld, Material, Motion, NoListener, RigidBody, World, ACTIVATE};
    let (mut file, archive) = construction::open_wad();
    let template = RagdollTemplate::build(&construction::model(&mut file, &archive, RAGDOLL_MODEL)).unwrap_or_else(|e| panic!("{e}"));
    let mut w = HavokWorld::new(World::default(), CollisionInput::opening_level(), QualityInputs::opening_level(), GroupFilter { layer_table: OPENING_LEVEL_LAYER_TABLE }, Broadphase::opening_level());
    let material = Material { response_type: 1, friction: 0.5, restitution: 0.0 };
    let plate = RootShape::Convex(Convex::Box(BoxShape::new([40.0, 1.0, 40.0, 0.0], 0.05)));
    let ground = w.create_entity(RigidBody::new(Motion::new_fixed([0.0, -1.05, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 1), material, u32::MAX, 0xFFFF), plate, 1, 1);
    w.add_entity(ground, ACTIVATE, &mut NoListener);
    let mut people: Vec<_> = (0..10)
        .map(|i| {
            let mut p = template.instance(&mut w);
            let turn = mercs2_core::glam::Quat::from_rotation_y(0.63 * i as f32);
            for &b in &p.bodies {
                let (t, q) = w.motion(b).transform();
                let t = turn * t + mercs2_core::glam::Vec3::new(3.0 * i as f32 - 14.0, 0.2, 0.0);
                w.motion_mut(b).set_position_and_rotation([t.x, t.y, t.z, 0.0], (turn * q).to_array());
            }
            p.add(&mut w, &mut NoListener);
            p
        })
        .collect();
    assert!(people.iter().all(|p| p.in_world()));
    let (mut gap, mut asleep, mut longest) = (0.0f32, None, std::time::Duration::ZERO);
    for step in 0..3600 {
        let t = std::time::Instant::now();
        w.step(1.0 / 60.0, &mut NoListener, &mut |_, _, _| {});
        longest = longest.max(t.elapsed());
        gap = people.iter().map(|p| p.largest_gap(&w)).fold(gap, f32::max);
        if people.iter().all(|p| p.asleep(&w)) {
            asleep = Some(step);
            break;
        }
    }
    let heights: Vec<f32> = people.iter().map(|p| w.motion(p.bodies[0]).transform().0.y).collect();
    for (i, p) in people.iter().enumerate() {
        let names = ["hips", "spine", "l thigh", "r thigh", "r shin", "l shin", "chest", "head", "r bicep", "l bicep", "l forearm", "r forearm"];
        let at: Vec<String> = p.bodies.iter().zip(names).map(|(&b, n)| { let c = w.motion(b).center_of_mass(); format!("{n} ({:.2}, {:.2}, {:.2})", c.x - 3.0 * i as f32 + 14.0, c.y, c.z) }).collect();
        println!("person {i}: {}", at.join(" "));
    }
    println!("asleep after {asleep:?} steps, widest joint gap {gap:.4} m, longest step {longest:?}, hips at {heights:?}");
    assert!(gap < 0.08, "a joint opened {gap} m");
    // Dropped straight down and limp, half of them fold onto their knees and head with the hips up, the rest lie: nobody
    // stands (the template's hips are 1.06 m up) and no body's centre is in the ground.
    let standing = template.bodies[0].motion.transform().0.y;
    assert!(heights.iter().all(|&h| h < standing / 2.0), "somebody stands: {heights:?}");
    let lowest = people.iter().flat_map(|p| &p.bodies).map(|&b| w.motion(b).center_of_mass().y).fold(f32::INFINITY, f32::min);
    assert!(lowest > 0.0, "a body's centre is {lowest} m from the ground");
    assert!(asleep.is_some(), "somebody never slept");
    for mut p in people.drain(..) {
        p.remove(&mut w, &mut NoListener);
        p.release(&mut w);
    }
    assert_eq!(w.entities.joints.iter().count(), 0);
}
