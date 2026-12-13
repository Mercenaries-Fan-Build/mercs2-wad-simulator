//! Reader 6 of the hit ring (`0x62E990`, the ring's bit 1, handle `[0x1176010]`): the effect of a hit that left no puff
//! (HANDOVER_IMPACT_17R section 1, HANDOVER_IMPACT_18).
//!
//! A record starts an effect when its damage `+0x48` is not below 5.0 (`[0xB9B700]`, `0x62EA18`) or its surface `+0x54` is water
//! (`0x5DA4C94E`, `0x62E9DF`), and its no-puff byte `+0x58` is 1 (`0x62EA32`: the mark `FUN_00497180` started no puff). The row of
//! the effect table E ([`ParticleMatrix`], `0x017BBD50`) is water for water, else the record's `+0x4C`: the hit thing's ParticleKey
//! (`0x62EB1E`; [`particle_key`] is how the hit scan `0x5305E0` fills it, HANDOVER_IMPACT_19T section 1.3). The column is the record's
//! DamageKey `+0x50` (`0x62EB29`, `0x62EC46`). The cell's
//! first dword is the name hash of the worldentity template to spawn (`0x672F60`); 0 starts nothing (`0x62EC52`). The spawn
//! (`0x48E1C0` → `0x48E1CC`) puts it at the hit position with the frame [`frame`] builds from the record's normal.

use glam::{Mat3, Quat, Vec3};
use mercs2_combat::projectile::HitMessage;
use mercs2_decal::table::ParticleMatrix;

/// `pandemic_hash_m2("water")`: the surface of a water hit and the row reader 6 takes for it (`0x62EB0C`).
pub const WATER: u32 = 0x5DA4_C94E;

/// `[0xB9B700]`: the damage below which a hit away from water starts no effect.
pub const DAMAGE_THRESHOLD: f32 = 5.0;

/// `[0xBEB7A8]`, a double: the squared length the first tangent must reach (`0x48E23E`).
const TANGENT_EPSILON: f64 = 0.001;

/// The effect reader 6 starts for one hit: the template's name hash and where and how it is placed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitEffect {
    pub template: u32,
    pub position: Vec3,
    /// The frame `0x48E1CC` builds: its second axis is the hit normal.
    pub rotation: Quat,
}

/// The record's `+0x4C` for a hit on an object (`0x530B7A`..`0x530BBF`, `0x530E30`..`0x530E5A`): for a hero's round that passes the
/// head test on a character (`head_shot`: `0x530BB1`) the ParticleKey record of `Bone_Head` (`0x6320A0`), else the record of the
/// struck part, `0x632050` (`0x41D3C0` names the part by the shape key). `rows` are the template's ParticleKey records
/// ([`mercs2_combat::stats::particle_key_of`] takes the one named, else the default).
///
/// Not read: the part of a shape key (`0x41D3C0`, `0x41D1C0`), so a named part (a building's pieces carry their own rows) takes the
/// default; a thing with no template row gives 0, which table E reads as its row 0. The terrain key of a terrain cell
/// (`0x632050`'s class-13 branch, `0x41D410`) is the runtime's ([`crate::runtime::GameRuntime`]).
pub fn particle_key(person: bool, hero_head_shot: bool, rows: Option<&[(u32, u32)]>) -> u32 {
    let name = if person && hero_head_shot { mercs2_combat::projectile::BONE_HEAD } else { 0 };
    rows.and_then(|r| mercs2_combat::stats::particle_key_of(r, name)).unwrap_or(0)
}

/// The gates of `0x62EA18` and `0x62EA32`: damage not below [`DAMAGE_THRESHOLD`] or a water surface, and the no-puff byte set.
pub fn passes(m: &HitMessage) -> bool {
    let water = m.surface_key == WATER;
    (water || !(DAMAGE_THRESHOLD > m.amount)) && m.no_decal
}

/// The row of table E (`0x62EB08`..`0x62EB1E`): water for a water surface, else `key`, the record's `+0x4C`.
pub fn row_key(m: &HitMessage, key: u32) -> u32 {
    if m.surface_key == WATER {
        WATER
    } else {
        key
    }
}

/// `0x401630`: `v` over its length (`0x401740`), or 0 for a zero length.
fn normalised(v: Vec3) -> Vec3 {
    let len = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if len != 0.0 {
        let inv = 1.0 / len;
        Vec3::new(v.x * inv, v.y * inv, v.z * inv)
    } else {
        Vec3::ZERO
    }
}

/// The rotation `0x48E1CC` hands the spawner for the direction `normal` (`[ebp+0xC]` is the position, `edi` the direction, which
/// reader 6 leaves at the record's normal `+0x3C`, `0x62EC6A`): `v` = `normal` normalised; the tangent `u` is `Z x v`
/// = `(-v.y, v.x, 0)`, or `X x v` = `(0, -v.z, v.y)` when the first's squared length is below 0.001, normalised; the matrix has the
/// rows `u`, `v`, `u x v` and the position (`0x48E3F7`: `FUN_008231D0`, the quaternion of the rows as the mark's frame is made).
pub fn frame(normal: Vec3) -> Quat {
    let v = normalised(normal);
    let mut t = Vec3::new(-v.y, v.x, 0.0);
    if f64::from(t.x * t.x + t.y * t.y) < TANGENT_EPSILON {
        t = Vec3::new(0.0, -v.z, v.y);
    }
    let u = normalised(t);
    let w = Vec3::new(u.y * v.z - u.z * v.y, u.z * v.x - u.x * v.z, u.x * v.y - u.y * v.x);
    Quat::from_mat3(&Mat3::from_cols(u, v, w)).normalize()
}

/// Reader 6 on one record with the row key `key` (its `+0x4C`): the effect it starts, `None` when a gate stops it, table E has
/// no counts (`0x62EC34`..`0x62EC44`) or its cell names no template (`0x62EC52`).
pub fn read(m: &HitMessage, key: u32, table: &ParticleMatrix) -> Option<HitEffect> {
    if !passes(m) {
        return None;
    }
    let cell = table.cell(row_key(m, key), m.damage_key)?;
    if cell[0] == 0 {
        return None;
    }
    Some(HitEffect { template: cell[0], position: Vec3::from(m.pos), rotation: frame(Vec3::from(m.normal)) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(amount: f32, surface: u32, no_decal: bool) -> HitMessage {
        HitMessage {
            round: 0x4000_0001,
            hit: 0x4000_0002,
            body: 0,
            shape_key: 0,
            shape_sub: 0,
            node: 0,
            pos: [1.0, 2.0, 3.0],
            dir: [0.0, 0.0, 1.0],
            normal: [0.0, 1.0, 0.0],
            amount,
            particle_key: 0,
            damage_key: 0x74FD_1BA9,
            surface_key: surface,
            no_decal,
            serial: 1,
        }
    }

    /// A hit with 5.0 or more damage passes, one below does not; water passes at any damage; a hit whose mark started a puff never does.
    #[test]
    fn the_gates_are_the_damage_threshold_water_and_the_no_puff_byte() {
        assert!(passes(&hit(5.0, 0x0D97_CED0, true)));
        assert!(!passes(&hit(4.99, 0x0D97_CED0, true)));
        assert!(passes(&hit(0.0, WATER, true)));
        assert!(!passes(&hit(100.0, 0x0D97_CED0, false)));
    }

    /// The frame's second axis is the normal for a wall, a floor, a slope and the normal that sends the first tangent to its
    /// fallback; the three axes are orthonormal and right-handed.
    #[test]
    fn the_frame_turns_the_second_axis_to_the_normal() {
        for n in [Vec3::Y, -Vec3::Y, Vec3::X, Vec3::Z, Vec3::new(0.3, 0.8, -0.5).normalize(), Vec3::new(0.0, 0.0, -1.0)] {
            let q = frame(n);
            assert!((q * Vec3::Y - n).length() < 1e-5, "Y -> normal for {n:?}: {:?}", q * Vec3::Y);
            assert!((q * Vec3::X).length() > 0.999 && (q * Vec3::X).dot(q * Vec3::Y).abs() < 1e-5);
            assert!(((q * Vec3::X).cross(q * Vec3::Y) - q * Vec3::Z).length() < 1e-5, "right-handed for {n:?}");
        }
    }

    /// A floor (normal +Y): the first tangent `(-1, 0, 0)` has length 1 and is kept; a normal on the Z axis falls to `X x v`.
    #[test]
    fn the_first_tangent_is_z_cross_the_normal_and_x_cross_it_for_a_vertical_axis() {
        assert!(((frame(Vec3::Y) * Vec3::X) - Vec3::new(-1.0, 0.0, 0.0)).length() < 1e-5);
        assert!(((frame(Vec3::Z) * Vec3::X) - Vec3::new(0.0, -1.0, 0.0)).length() < 1e-5, "Z x Z is 0: X x Z = (0, -1, 0)");
    }

    /// The helmet's key only for a hero's round that passes the head test on a character; every other hit takes the default
    /// record; a thing with no rows gives 0.
    #[test]
    fn the_helmet_key_comes_from_a_hero_head_shot_alone() {
        let (flesh, helmet) = (0x1A25_FA25, 0xF7F3_B4D4);
        let rows = [(0, flesh), (mercs2_combat::projectile::BONE_HEAD, helmet)];
        assert_eq!(particle_key(true, true, Some(&rows)), helmet);
        assert_eq!(particle_key(true, false, Some(&rows)), flesh, "a body shot");
        assert_eq!(particle_key(false, true, Some(&rows)), flesh, "not a character");
        assert_eq!(particle_key(true, true, Some(&[(0, flesh)])), flesh, "no Bone_Head record: the default");
        assert_eq!(particle_key(true, true, None), 0);
    }

    /// Without counts the table starts nothing; a cell with no template starts nothing; a row key the table lacks reads row 0.
    #[test]
    fn an_empty_table_and_an_empty_cell_start_nothing() {
        let m = hit(20.0, 0x0D97_CED0, true);
        assert_eq!(read(&m, 0, &ParticleMatrix::default()), None);
        let (r0, r1, c0, c1, template) = (0xED05_7225u32, 0x1A25_FA25u32, 0xED05_7225u32, 0x74FD_1BA9u32, 0xF9AB_154Bu32);
        let mut body = Vec::new();
        for w in [r0, r1, c0, c1, 0, 0, 0, 0, 0, 0, template, 0] {
            body.extend_from_slice(&w.to_le_bytes());
        }
        let table = ParticleMatrix::parse(2, 2, &body).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(read(&m, r1, &table).map(|e| (e.template, e.position)), Some((template, Vec3::new(1.0, 2.0, 3.0))));
        assert_eq!(read(&m, r0, &table), None, "row 0's cell names nothing");
        assert_eq!(read(&m, 0x1234_5678, &table), None, "an unknown key reads row 0");
        assert_eq!(read(&hit(4.0, 0x0D97_CED0, true), r1, &table), None, "below the threshold");
    }
}
