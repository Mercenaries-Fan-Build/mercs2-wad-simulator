//! `0x5873E0`: whether a target is inside the arc of one of a seat's gun mounts. The arithmetic of the listing
//! (`0x5873EC`..`0x587764`) on the facts the world reads for one ControllerWeapon record and its Turret. Its own file
//! because the exe has it as a function of its own, apart from the mind's weighing.
//!
//! PROVEN from the bytes: `0xDF5B10` is 180/pi (`0x42652EE0`), `0xB92874` is 2.0, `0xBEAA2C` is -0.0 (so `0x824E20`
//! rotates by the inverse of the frame's quaternion), `0xB9B664` is pi (the matrix slot `TransformNormal` ignores).
//! INFERRED: the names of the two limit pairs (the listing's `+0x10/+0x14` is what the port's notes call "yaw", and
//! `+0x2C/+0x30` "pitch"); the listing's first test compares the elevation of the first bone's vector.

use mercs2_core::glam::{Quat, Vec3};

/// `0xDF5B10`: 180/pi. The limits are in degrees, and the angles are radians.
const DEGREES: f32 = f32::from_bits(0x4265_2EE0);

/// A bone's frame as `0x6904E0` gives it: the position (`+0`) and the rotation (`+0x10`, quaternion x, y, z, w).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub pos: Vec3,
    pub rot: Quat,
}

/// One pair of limits of a `Turret` record: `lo` and `hi`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub lo: f32,
    pub hi: f32,
}

/// Everything `0x5873E0` reads for one ControllerWeapon record of the seat and its Turret.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arc {
    /// The vehicle's transform (`0x665AF0`).
    pub vehicle: Frame,
    /// The turret's first bone (`Turret +0x04`) in the vehicle's model; `None` when `0x6904E0` finds no such bone.
    pub bone1: Option<Frame>,
    /// Whether the turret's second bone (`+0x20`) is found. Its frame only decides the branch: its vector and pitch are
    /// computed by the listing (`0x5876BF`) and read by no branch.
    pub bone2_found: bool,
    /// `Turret +0x08`, `+0x0C`: the axes of the first bone's local vector that the first test reads.
    pub axes1: [i32; 2],
    /// `Turret +0x10`, `+0x14`.
    pub first: Limits,
    /// `Turret +0x2C`, `+0x30`.
    pub second: Limits,
    /// The weapon record's `+0x5C` bits 0..3, sign-extended: the axis of the first vector's x.
    pub weapon_axis: i32,
    /// The weapon's least distance: the out float of `0x585840` at the record's `+0x10`.
    pub min_range: f32,
    /// The record's `+0x24`: the cosine whose arc-cosine is the cone angle.
    pub cone_cos: f32,
    /// `0x5873E0`'s fourth argument (`[ebp+0x14]`).
    pub scale: f32,
    /// The target's point (`Known +0x08`) and its distance (`Known +0x5C`).
    pub target: Vec3,
    pub distance: f32,
}

/// `0x824E20`: a world point in a frame, `conj(rot) * (p - pos)`.
fn in_frame(f: &Frame, p: Vec3) -> Vec3 {
    f.rot.conjugate() * (p - f.pos)
}

/// A component of a vector by its axis index. An index outside 0..3 reads a slot the listing never writes (undefined in
/// the exe); 0 is used here.
fn component(v: Vec3, axis: i32) -> f32 {
    match axis {
        0 => v.x,
        1 => v.y,
        2 => v.z,
        _ => 0.0,
    }
}

/// `0x5873E0`: true when the mount's arc holds the target.
pub fn arc_holds(a: &Arc) -> bool {
    // `587496`..`5874AC`: the weapon's least distance is no more than the target's distance
    if a.min_range > a.distance {
        return false;
    }
    // `587501`..`587523`: the cone angle, a float
    let cone = (f64::from(a.cone_cos).acos()) as f32;
    // `0x5873E0` leaves the centre of the first test in `[esp+0x28]` (set only when the first bone is found)
    let mut centre = 0.0_f32;
    if let Some(bone) = a.bone1 {
        // `5874E9`..`587545`: the target in the vehicle's frame, then in the bone's frame, less the bone's position
        let local = in_frame(&bone, in_frame(&a.vehicle, a.target)) - bone.pos;
        let (x, y, z) = (component(local, a.weapon_axis), component(local, a.axes1[0]), component(local, a.axes1[1]));
        // `0x823D80`: the pitch of (x, y, z), asin(y / len); 0 when len is not above 0
        let len = (x * x + y * y + z * z).sqrt();
        let pitch = if len > 0.0 { (f64::from(y / len)).asin() as f32 } else { 0.0 };
        centre = y;
        let up = DEGREES * pitch;
        // `5875C8`..`58760F`: the first pair, scaled by the fourth argument
        if up > a.scale * a.first.hi + centre {
            return false;
        }
        if (2.0 - a.scale) * a.first.lo - centre > up {
            return false;
        }
    }
    // `587619`..`587707`: the second bone must be found for the second pair to be tested
    if !a.bone2_found {
        return true;
    }
    // `5876C4`..`587707`: the cone angle against the second pair
    let up = DEGREES * cone;
    if up > a.scale * a.second.hi + centre {
        return false;
    }
    (2.0 - a.scale) * a.second.lo - centre <= up
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_origin() -> Frame {
        Frame { pos: Vec3::ZERO, rot: Quat::IDENTITY }
    }

    /// A mount on a vehicle at the origin, whose first bone is at the origin too, so the local vector is the target's
    /// point. The weapon's x is axis 0, the first pair reads the elevation on axis 1 and the second bone is found.
    fn mount(target: Vec3) -> Arc {
        Arc {
            vehicle: at_origin(),
            bone1: Some(at_origin()),
            bone2_found: true,
            axes1: [1, 2],
            first: Limits { lo: -10.0, hi: 10.0 },
            second: Limits { lo: -90.0, hi: 90.0 },
            weapon_axis: 0,
            min_range: 0.0,
            cone_cos: 0.5,
            scale: 1.0,
            target,
            distance: target.length(),
        }
    }

    #[test]
    fn a_target_inside_the_arc_is_held() {
        assert!(arc_holds(&mount(Vec3::new(0.0, 0.0, 10.0))));
    }

    #[test]
    fn a_target_outside_the_first_pair_is_not_held() {
        // 45 degrees of elevation against a first pair of -10..10 with the centre at the point's height (5)
        assert!(!arc_holds(&mount(Vec3::new(0.0, 5.0, 5.0))));
    }

    #[test]
    fn a_target_outside_the_second_pair_is_not_held() {
        // a cone of 60 degrees against a second pair of -90..90 with a centre of 0, once the first pair is widened
        let mut a = mount(Vec3::new(0.0, 0.0, 10.0));
        a.second = Limits { lo: -10.0, hi: 10.0 };
        assert!(!arc_holds(&a));
    }

    #[test]
    fn a_target_nearer_than_the_least_range_is_not_held() {
        let mut a = mount(Vec3::new(0.0, 0.0, 10.0));
        a.min_range = 20.0;
        assert!(!arc_holds(&a));
    }
}
