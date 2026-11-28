//! What the narrowphase reads and writes besides the shapes: the collision input
//! (`hkpProcessCollisionInput`, the world's at `hkpWorld+0x6C` and the narrowphase job's copy), the
//! dispatcher's collision-quality table and quality infos (`FUN_008C4430`), the process output
//! (`hkpProcessCollisionOutput`, a stack object of `FUN_008FDA80`), and the contact manager calls the
//! agents make (`hkpSimpleConstraintContactMgr` vtable `0xB589D4`).
//!
//! Sources: `query_path.md` §1.4–§1.5, `convex_triangle.md` §1, §2.6 and §7, `support_and_tim.md` §2.3
//! and §3, and `FUN_008C4430` / its call site `0x8D9A9E`..`0x8D9B62` in the world constructor and
//! `FUN_008FDA80`, read in the asm and the decomp at those addresses.

use super::contact::ContactPoint;
use super::world::StepInfo;
use super::x87::{ld, st};

/// `f64 [0xBEA940]` = 0.5.
const HALF: f64 = 0.5;
/// `f64 [0xB12080]` = −2.0: manifoldTim's factor (`0x8C4485`).
const MANIFOLD_TIM_FACTOR: f64 = -2.0;
/// `f64 [0xBEAA30]` = −1.0: createContact's factor (`0x8C449C`).
const CREATE_CONTACT_FACTOR: f64 = -1.0;
/// `f32 [0xB5817C]` = bits `0xE02D78EC`: quality info `+0x14` and `+0x18` (`0x8C44BD`).
const MIN_SEPARATION_BITS: u32 = 0xE02D_78EC;
/// `f32 [0xB58FF0]` = 9.81: |g| when the gravity's length is 0 (`0x8D9AE6`).
const DEFAULT_GRAVITY_LENGTH_BITS: u32 = 0x411C_F5C3;
/// Quality info[0] `+0x38`, the constraint priority the contact manager's ctor takes (`0x8D46A0`): the
/// u16 the world ctor stores at p + 0x10 (`mov word [esp+0x34], 1` at `0x8D9B42`), which
/// `FUN_008C4430` copies (`0x8C44B9`); 1 = PRIORITY_PSI. Captured: `0x2021F5C8` = 1.
pub const INFO0_PRIORITY: u8 = 1;

/// `hkpWorldCinfo::ContactPointGeneration` 2, `CONTACT_POINT_REJECT_MANY`.
pub const CONTACT_POINT_REJECT_MANY: u8 = 2;

/// One collision-quality info record (`dispatcher + 0x1C60 + 0x40·i`, built by `FUN_008C4430`). The
/// fields the discrete narrowphase reads are named; the record's other words (the ToI fields, the
/// priority) are not on this path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityInfo {
    /// `+0x04`: the add-new-point threshold when dimA + dimB = 4 (read at `0x92A784`).
    pub create_4d_contact: f32,
    /// `+0x08`: the add-new-point threshold otherwise (`0x92A789`).
    pub create_contact: f32,
    /// `+0x0C`: the refresh-only gate (`0x901678`).
    pub manifold_tim_distance: f32,
    /// `+0x10`: the continuous flag (int). Nonzero is not ported.
    pub use_continuous_physics: i32,
    /// `+0x14`: the 1n machine's reset distance factor (`0x90CB26`).
    pub min_separation: f32,
}

/// The inputs of `FUN_008C4430` the quality infos depend on, as the world constructor builds them at
/// `0x8D9A9E`..`0x8D9B5E` from the world cinfo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityInputs {
    /// p[0]: |gravity|.
    pub gravity_length: f32,
    /// p[1]: the collision tolerance (collision input `+4`).
    pub tolerance: f32,
    /// p[2]: cinfo `+0x64`, expectedMinPsiDeltaTime.
    pub expected_min_psi_delta_time: f32,
    /// Byte `+0x19`: cinfo `+0x70` contactPointGeneration == 2.
    pub reject_many: bool,
    /// Byte `+0x1A`: contactPointGeneration ≥ 1.
    pub contact_point_generation_nonzero: bool,
}

impl QualityInputs {
    /// The world constructor's derivation (`0x8D9AA7`..`0x8D9B2A`): |g| = f32(√f32((g.x·g.x + g.y·g.y)
    /// + g.z·g.z)), replaced by 9.81 when it compares equal to 0.
    pub fn new(gravity: [f32; 4], tolerance: f32, expected_min_psi_delta_time: f32, contact_point_generation: u8) -> QualityInputs {
        let (x, y, z) = (ld(gravity[0]), ld(gravity[1]), ld(gravity[2]));
        let l2 = st((x * x + y * y) + z * z);
        let mut gravity_length = st(ld(l2).sqrt());
        if gravity_length == 0.0 {
            gravity_length = f32::from_bits(DEFAULT_GRAVITY_LENGTH_BITS);
        }
        QualityInputs {
            gravity_length,
            tolerance,
            expected_min_psi_delta_time,
            reject_many: contact_point_generation == CONTACT_POINT_REJECT_MANY,
            contact_point_generation_nonzero: contact_point_generation >= 1,
        }
    }

    /// The opening level's world ([`havok_contact/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/README.md) §3): gravity (0, −9, 0), tolerance the cinfo
    /// default `0x3DCCCCCD` (`0xB11FD8`), expectedMinPsiDeltaTime the cinfo default 1/30 (`0xBEAB14`),
    /// contactPointGeneration REJECT_MANY.
    pub fn opening_level() -> QualityInputs {
        QualityInputs::new([0.0, -9.0, 0.0, 0.0], f32::from_bits(0x3DCC_CCCD), f32::from_bits(0x3D08_8889), CONTACT_POINT_REJECT_MANY)
    }

    /// Quality info[0] (`dispatcher + 0x1C60`) as `FUN_008C4430` writes it (`0x8C4454`..`0x8C44D0`):
    /// f = f32(((p0·0.5)·p2)·p2); +0x04 = tol; +0x08 = f32(f·−1.0) when byte +0x1A is set, else tol;
    /// +0x0C = f32(f·−2.0) when byte +0x19 is set, else tol; +0x10 = 0; +0x14 = f32 `0xE02D78EC`.
    pub fn info0(&self) -> QualityInfo {
        let f = st(((ld(self.gravity_length) * HALF) * ld(self.expected_min_psi_delta_time)) * ld(self.expected_min_psi_delta_time));
        QualityInfo {
            create_4d_contact: self.tolerance,
            create_contact: if self.contact_point_generation_nonzero { st(ld(f) * CREATE_CONTACT_FACTOR) } else { self.tolerance },
            manifold_tim_distance: if self.reject_many { st(MANIFOLD_TIM_FACTOR * ld(f)) } else { self.tolerance },
            use_continuous_physics: 0,
            min_separation: f32::from_bits(MIN_SEPARATION_BITS),
        }
    }
}

/// The dispatcher's 10×10 collision-quality table (`dispatcher + 0x1BB0`, `FUN_008C4430` from
/// `0x8C4600` on: `memset(1)`, then the bytes it stores) indexed `[qualityA·10 + qualityB]` with the
/// collidables' quality types (entity `+0x2A`). The value v selects quality info[v − 1]; 0 makes no
/// agent.
pub const COLLISION_QUALITY_TABLE: [u8; 100] = {
    let mut t = [1u8; 100];
    let set: [(usize, u8); 64] = [
        (0x0B, 0), (0x0C, 0), (0x13, 2), (0x0D, 1), (0x0E, 3), (0x0F, 4), (0x10, 3), (0x12, 5),
        (0x15, 0), (0x16, 0), (0x1D, 2), (0x17, 1), (0x18, 2), (0x19, 2), (0x1A, 2), (0x1C, 2),
        (0x5B, 2), (0x5C, 2), (0x63, 2), (0x5D, 1), (0x5E, 2), (0x5F, 2), (0x60, 2), (0x62, 2),
        (0x1F, 1), (0x20, 1), (0x27, 1), (0x21, 1), (0x22, 1), (0x23, 1), (0x24, 2), (0x26, 1),
        (0x29, 3), (0x2A, 2), (0x31, 2), (0x2B, 1), (0x2C, 1), (0x2D, 2), (0x2E, 2), (0x30, 2),
        (0x33, 4), (0x34, 2), (0x3B, 2), (0x35, 1), (0x36, 2), (0x37, 2), (0x38, 2), (0x3A, 2),
        (0x3D, 3), (0x3E, 2), (0x45, 2), (0x3F, 2), (0x40, 2), (0x41, 2), (0x42, 2), (0x44, 2),
        (0x51, 5), (0x52, 2), (0x59, 2), (0x53, 1), (0x54, 2), (0x55, 2), (0x56, 2), (0x58, 2),
    ];
    let mut i = 0;
    while i < set.len() {
        t[set[i].0] = set[i].1;
        i += 1;
    }
    t
};

/// The narrowphase job's collision input (`hkpProcessCollisionInput`; the job's copy at
/// `FUN_008FDA80`'s `param_1 + 0x10`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollisionInput {
    /// `+0x04` tolerance.
    pub tolerance: f32,
    /// `+0x20` aabb32 offsetLow, `+0x30` offsetHigh, `+0x40` scale: the broadphase's quantisation.
    pub aabb32_offset_low: [f32; 4],
    pub aabb32_offset_high: [f32; 4],
    pub aabb32_scale: [f32; 4],
    /// `+0x50` stepInfo (the job copies it from its own at `FUN_008FDA80` decomp lines 89–92).
    pub step_info: StepInfo,
    /// `+0x68`: the byte whose nonzero value defers new points to the potential-contact pass
    /// (`0x92A7A7`, `0x9186B7`). Nonzero is not ported.
    pub flag68: u8,
}

impl CollisionInput {
    /// The opening level's world collision input `0x20017E80` in the capture
    /// `20261103_new-game-first-mission-start`: tolerance `+0x04` = `0x3DCCCCCD` (0.1, the cinfo default
    /// `0xB11FD8`), offsets `+0x20` and `+0x30` = (4096, 1000, 4096, 0) and scale `+0x40` = (`0x487FFC00`,
    /// `0x49831063`, `0x487FFC00`, 0), the quantisation of the broadphase's extents (−4096, −1000,
    /// −4096)..(4096, 1000, 4096) ([`havok_contact/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/README.md) §3); `+0x68` = 0. The step info is each
    /// step's.
    pub fn opening_level() -> CollisionInput {
        let offset = [f32::from_bits(0x4580_0000), f32::from_bits(0x447A_0000), f32::from_bits(0x4580_0000), 0.0];
        CollisionInput {
            tolerance: f32::from_bits(0x3DCC_CCCD),
            aabb32_offset_low: offset,
            aabb32_offset_high: offset,
            aabb32_scale: [f32::from_bits(0x487F_FC00), f32::from_bits(0x4983_1063), f32::from_bits(0x487F_FC00), 0.0],
            step_info: StepInfo { start_time: 0.0, end_time: 0.0, delta_time: 0.0, inv_delta_time: 0.0 },
            flag68: 0,
        }
    }
}

/// The agent config the world's collision input points at (`+0x6C`; `hkpCollisionAgentConfig`), read by
/// the iterative linear cast `0x8CF700` through its cast input `+0x68`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentConfig {
    /// `+0x00` the iterative linear cast's early-out distance (`0x8CF886`, `0x8CFAEC`).
    pub linear_cast_early_out_distance: f32,
    /// `+0x04` the iterative linear cast's iteration count (`0x8CF95E`).
    pub linear_cast_max_iterations: i32,
}

impl AgentConfig {
    /// The config `0x1FFDFFB0` that the collision input `0x20017E80` points at in all five captures:
    /// `+0x00` = `0x3C23D70A` (0.01), `+0x04` = 20.
    pub fn opening_level() -> AgentConfig {
        AgentConfig { linear_cast_early_out_distance: f32::from_bits(0x3C23_D70A), linear_cast_max_iterations: 20 }
    }
}

/// One output point (`hkpProcessCollisionOutput` `+0x10` on, stride 0x30): the 32-byte
/// `hkContactPoint` and at `+0x20` the u32 contact point id (zero-extended u16; 0xFFFF for none).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutputPoint {
    pub point: ContactPoint,
    pub id: u32,
}

/// `f32 [0xBEAB40]`: the output's ToI time at `+0x3030` before a step (`FUN_008FDA80` `local_70`).
pub const OUTPUT_NO_TOI_BITS: u32 = 0x7F7F_FFEE;

/// The point capacity of the output: points sit from `+0x10` up to the ToI record at `+0x3030`
/// (`FUN_008FDA80`'s `local_30a0`), 256 whole points. The exe's behaviour past it is not read.
pub const OUTPUT_CAPACITY: usize = 256;

/// `hkpProcessCollisionOutput` for one top-level entry: `+0x00` the write pointer is
/// `points.len()`; the points written so far; `+0x3030` the ToI record's time, which `FUN_008FDA80`
/// initialises to `f32 [0xBEAB40]` (`local_70`) and which no discrete path of the port writes.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessOutput {
    pub points: Vec<OutputPoint>,
    pub toi_time: f32,
}

impl Default for ProcessOutput {
    /// The output `FUN_008FDA80` hands each entry: no point, ToI time `0x7F7FFFEE`.
    fn default() -> ProcessOutput {
        ProcessOutput { points: Vec::new(), toi_time: f32::from_bits(OUTPUT_NO_TOI_BITS) }
    }
}

impl ProcessOutput {
    /// Appends a point at the write pointer (`*output = point; output += 0x30`).
    pub fn push(&mut self, p: OutputPoint) {
        if self.points.len() >= OUTPUT_CAPACITY {
            panic!("process output: a {}th point passes the {OUTPUT_CAPACITY}-point buffer of FUN_008FDA80, whose overflow handling is not read", self.points.len() + 1);
        }
        self.points.push(p);
    }
}

/// The contact manager slots the convex-vs-triangle agent calls (`convex_triangle.md` §7).
pub trait ContactMgr {
    /// Slot `+0x0C` addContactPoint `0x8D3DA0` (cdA, cdB, input, output, gskCache, cp): answers the
    /// new point's id, or 0xFFFF when the manager refuses it.
    fn add_contact_point(&mut self, point: &ContactPoint) -> u16;
    /// Slot `+0x14` removeContactPoint `0x8D4180` (id zero-extended, output.constraintOwner).
    fn remove_contact_point(&mut self, id: u16);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Quality info[0] of the capture `20261103_new-game-first-mission-start` (dispatcher
    /// `0x2021D930 + 0x1C60` = `0x2021F590`): +0x04 `0x3DCCCCCD`, +0x08 `0xBBA3D70B`, +0x0C
    /// `0xBC23D70B`, +0x10 0, +0x14 `0xE02D78EC`.
    #[test]
    fn info0_reproduces_the_captured_record() {
        let qi = QualityInputs::opening_level().info0();
        assert_eq!(
            [qi.create_4d_contact, qi.create_contact, qi.manifold_tim_distance, qi.min_separation].map(f32::to_bits),
            [0x3DCC_CCCD, 0xBBA3_D70B, 0xBC23_D70B, 0xE02D_78EC]
        );
        assert_eq!(qi.use_continuous_physics, 0);
    }

    /// The collision-quality table against the capture's 100 bytes at dispatcher `+0x1BB0`
    /// (`0x2021F4E0`).
    #[test]
    fn the_quality_table_is_the_captured_table() {
        const CAPTURED: [u8; 100] = [
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 1, 3, 4, 3, 1, 5, 2, 1, 0, 0, 1, 2, 2, 2, 1, 2, 2, 1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 3, 2, 1, 1, 2, 2, 1, 2, 2,
            1, 4, 2, 1, 2, 2, 2, 1, 2, 2, 1, 3, 2, 2, 2, 2, 2, 1, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 5, 2, 1, 2, 2, 2, 1, 2, 2, 1, 2, 2, 1, 2, 2, 2, 1, 2, 2,
        ];
        assert_eq!(COLLISION_QUALITY_TABLE, CAPTURED);
    }
}
