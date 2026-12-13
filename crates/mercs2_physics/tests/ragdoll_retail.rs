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
