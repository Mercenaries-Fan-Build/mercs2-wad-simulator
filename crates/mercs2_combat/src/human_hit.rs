//! A struck human's hit record and the side its death clip is picked by.
//!
//! - The record: `HumanAnimationControllerNEW` `+0x40..+0x71`, written by `0x0068B280` for every hit message whose target has
//!   a controller (the hit consumer's call at `0x00526114`).
//! - The picker `0x0068B5B0` (`0x0068B390`, `0x0068B490`, `0x0068B520`), read by the human's death `0x00521810`: the
//!   DamageDirection of `DieAnimatedRagdoll`'s ActionTable row, from the table at `0x00D09308`.
//!
//! The instruction sequences are the PC v1.0 exe's; every constant is named with its address.

use mercs2_core::sine::sine;

/// `[0x00BBC7EC]`: a hit older than this many seconds picks nothing.
const FRESH: f32 = 0.25;
/// `[0x00BEA9A8]` / `[0x00D2FA5C]`: table steps per radian.
const STEPS: f32 = 8192.0f32 / f32::from_bits(0x40C9_0FDB);
/// `[0x00BBB99C]`.
const HALF: f32 = 0.5;
/// `[0x00DF9EE8]`: a quarter turn.
const QUARTER: f32 = f32::from_bits(0x3FC9_0FDB);
/// `[0x00BEAE50]`, `[0x00DFDCD0]`: the dot products under and over which the shot came from the front or the back.
const FRONT: f32 = f32::from_bits(0xBF34_FDF4);
const BACK: f32 = f32::from_bits(0x3F34_FDF4);
/// `[0x00B92B58]`: how far under the head bone a hit still counts as high.
const UNDER_HEAD: f32 = 0.1;
/// `[0x00B9854C]`: how far under the root bone a hit counts as low.
const UNDER_ROOT: f32 = 0.2;

/// `pandemic_hash_m2("Bone_Root")`, the lower of the two bones `0x0068B490` reads (the upper is `Bone_Head`).
pub const BONE_ROOT: u32 = 0xFAEF_B386;

/// `0x00D09308`: the DamageDirection by `[(side of the shot · 3 + height) · 2 + side of the hit]`.
pub const DEATH_DIRECTIONS: [u32; 24] = [
    0x46C2_3EC3, 0x46C2_3EC3, 0x72FE_BA3B, 0xBC33_1A02, 0xA777_0BD6, 0xA777_0BD6, //
    0x5DC2_4C72, 0x5DC2_4C72, 0xCCF8_B4D2, 0x2AE2_1FC9, 0xAA72_F76B, 0xAA72_F76B, //
    0x72A8_0B35, 0x72A8_0B35, 0x6A8F_71E3, 0x6A8F_71E3, 0xDA62_8978, 0xDA62_8978, //
    0xB00F_F0DA, 0xB00F_F0DA, 0x2ABC_C9F2, 0x2ABC_C9F2, 0xD9F6_4E93, 0xD9F6_4E93,
];

/// The controller's hit record. `age` stands for the clock pair `+0x40` / `+0x44`: the seconds since the record was written,
/// which the engine adds each frame ([`HumanHit::age`] = `(now − stamp) / 3000`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumanHit {
    /// `+0x40`, `+0x44`.
    pub age: f32,
    /// `+0x48`: where the man stood (GetTransform `0x00665AF0`).
    pub at: [f32; 3],
    /// `+0x54`: his heading in radians ([`heading`] of the RTHuman facing).
    pub yaw: f32,
    /// `+0x58`: the hit position (hit message `+0x24`).
    pub pos: [f32; 3],
    /// `+0x64`: the shot's unit direction (hit message `+0x30`).
    pub dir: [f32; 3],
    /// `+0x71`: the head test `0x00525810` on the same two.
    pub head: bool,
}

/// The heading of `(x, z)` as the exe writes it (`0x0068B2F4`..`0x0068B32E`): `−0.0 − atan2(−x, z)` in double precision,
/// 0 for a zero vector.
pub fn heading(x: f32, z: f32) -> f32 {
    let a = -0.0f32 - x;
    let t = if z == 0.0 && a == 0.0 { 0.0 } else { f64::from(a).atan2(f64::from(z)) as f32 };
    -0.0f32 - t
}

/// The sine and cosine of `angle` from the table `0x00CF2900`, the index rounded as `angle · steps + 0.5` truncated
/// (`cvttss2si`: `0x0068B565` in `hit_side`, `0x0068B3C0` in `shot_side`; an out-of-range angle gives `0x80000000`).
fn turn(angle: f32) -> (f32, f32) {
    let i = mercs2_core::x86::cvttss2si(angle * STEPS + HALF);
    (sine(i as u32), -0.0f32 - sine(i.wrapping_sub(0x800) as u32))
}

impl HumanHit {
    /// `0x0068B390(from_behind)`: which way the shot went past the man's heading. 0 into his face; 1 into his back when
    /// `from_behind` (the death passes 1), else 0; 2 and 3 across him, to his left and to his right.
    pub fn shot_side(&self, from_behind: bool) -> usize {
        let (s, c) = turn(self.yaw);
        let along = self.dir[2] * c + self.dir[0] * s;
        if FRONT > along {
            return 0;
        }
        if along > BACK {
            return usize::from(from_behind);
        }
        let (s, c) = turn(self.yaw + QUARTER);
        if 0.0 > self.dir[2] * c + self.dir[0] * s {
            2
        } else {
            3
        }
    }

    /// `0x0068B490` on the world heights of `Bone_Head` and `Bone_Root`: 2 high, 1 between, 0 low; 1 when the man's model
    /// has not both bones.
    pub fn height(&self, head: Option<f32>, root: Option<f32>) -> usize {
        let (Some(head), Some(root)) = (head, root) else { return 1 };
        if self.pos[1] > head - UNDER_HEAD {
            2
        } else if root - UNDER_ROOT > self.pos[1] {
            0
        } else {
            1
        }
    }

    /// `0x0068B520`: which side of the man's middle the hit sits on, 0 on the quarter turn's side, 1 on the other.
    pub fn hit_side(&self) -> usize {
        let (s, c) = turn(self.yaw + QUARTER);
        usize::from(!(s * (self.pos[0] - self.at[0]) + (self.pos[2] - self.at[2]) * c >= 0.0))
    }

    /// The picker `0x0068B5B0(from_behind)` (the record's valid byte `+0x70` is the record being there): `None` for a hit
    /// older than 0.25 s, else the entry of [`DEATH_DIRECTIONS`]. The height is 2 for a head shot only: without one
    /// `0x0068B490`'s 2 counts as 1 (`0x0068B609`).
    pub fn death_direction(&self, from_behind: bool, head: Option<f32>, root: Option<f32>) -> Option<u32> {
        if self.age > FRESH {
            return None;
        }
        let shot = self.shot_side(from_behind);
        let height = if self.head { 2 } else { self.height(head, root).min(1) };
        Some(DEATH_DIRECTIONS[(shot * 3 + height) * 2 + self.hit_side()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A man at the origin looking along +Z, hit at `pos` by a shot along `dir`.
    fn hit(pos: [f32; 3], dir: [f32; 3]) -> HumanHit {
        HumanHit { age: 0.0, at: [0.0; 3], yaw: heading(0.0, 1.0), pos, dir, head: false }
    }

    const HEAD: Option<f32> = Some(1.7);
    const ROOT: Option<f32> = Some(0.95);

    #[test]
    fn a_heading_is_the_angle_the_vector_points_at() {
        assert_eq!(heading(0.0, 1.0), 0.0);
        assert_eq!(heading(1.0, 0.0).to_bits(), QUARTER.to_bits(), "+X is a quarter turn");
        assert_eq!(heading(0.0, 0.0).to_bits(), (-0.0f32).to_bits(), "-0 - 0");
    }

    /// The four sides, the three heights and the two halves of the chest, each the table's own word.
    #[test]
    fn the_picker_reads_the_side_the_height_and_the_half() {
        let pick = |pos, dir, behind| hit(pos, dir).death_direction(behind, HEAD, ROOT).unwrap();
        let chest = [0.1, 1.3, 0.2];
        let front = [0.0, 0.0, -1.0];
        assert_eq!(pick(chest, front, true), 0x72FE_BA3B, "into the face, the quarter turn's (+X) half");
        assert_eq!(pick([-0.1, 1.3, 0.2], front, true), 0xBC33_1A02, "the other half");
        assert_eq!(pick([0.1, 0.3, 0.2], front, true), 0x46C2_3EC3, "a leg");
        assert_eq!(pick([0.1, 1.69, 0.2], front, true), 0x72FE_BA3B, "high without a head shot counts as the chest");
        assert_eq!(HumanHit { head: true, ..hit(chest, front) }.death_direction(true, HEAD, ROOT), Some(0xA777_0BD6));
        assert_eq!(pick(chest, [0.0, 0.0, 1.0], true), 0xCCF8_B4D2, "into the back");
        assert_eq!(pick(chest, [0.0, 0.0, 1.0], false), 0x72FE_BA3B, "the same without the flag");
        assert_eq!(pick(chest, [-1.0, 0.0, 0.0], true), 0x6A8F_71E3);
        assert_eq!(pick(chest, [1.0, 0.0, 0.0], true), 0x2ABC_C9F2);
        // a turned man: the same shot is from behind
        let turned = HumanHit { yaw: heading(0.0, -1.0), ..hit(chest, front) };
        assert_eq!(turned.shot_side(true), 1);
    }

    /// The control: a hit a quarter of a second old still picks, an older one answers nothing and the death is `Die`.
    #[test]
    fn an_old_hit_picks_nothing() {
        let h = |age| HumanHit { age, ..hit([0.0, 1.3, 0.2], [0.0, 0.0, -1.0]) }.death_direction(true, HEAD, ROOT);
        assert!(h(0.25).is_some());
        assert_eq!(h(0.2501), None);
    }

    /// A model without one of the two bones counts as hit between them.
    #[test]
    fn a_missing_bone_is_the_middle() {
        let h = hit([0.1, 0.1, 0.2], [0.0, 0.0, -1.0]);
        assert_eq!((h.height(HEAD, ROOT), h.height(None, ROOT), h.height(HEAD, None)), (0, 1, 1));
    }
}
