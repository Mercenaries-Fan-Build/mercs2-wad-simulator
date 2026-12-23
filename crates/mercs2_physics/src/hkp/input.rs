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
/// `f32 [0xB58178]`: info[0] `+0x24` and `+0x28` (`0x8C44D5`).
const INFO0_24_BITS: u32 = 0xDF0A_C723;
/// `f64 [0xB58170]`: info[0] `+0x2C` = f32(|x|) (`0x8C44E8`..`0x8C44F8`).
const INFO0_2C_BITS: u64 = 0xC3D1_58E4_6000_0000;
/// `f32 [0xBEAB40]`: info[0] `+0x30` (`0x8C44A9`).
const INFO0_30_BITS: u32 = 0x7F7F_FFEE;
/// `f64 [0xBEB450]` = 5.0 and `f64 [0xB58168]`: the dividends of `+0x1C` and `+0x20` in the continuous records
/// (`0x8C4547`, `0x8C454D`).
const DIVIDEND_1C_BITS: u64 = 0x4014_0000_0000_0000;
const DIVIDEND_20_BITS: u64 = 0x3F74_7AE1_4000_0000;
/// `f32 [0xB58FF0]` = 9.81: |g| when the gravity's length is 0 (`0x8D9AE6`).
const DEFAULT_GRAVITY_LENGTH_BITS: u32 = 0x411C_F5C3;
/// The four u16 priorities the world ctor stores at p + 0x10..0x16 (`0x8D9B42`..`0x8D9B57`): `+0x38` of info[0]
/// (`0x8C44B9`), info[1], info[2] and info[3] (`0x8C45CF`, `0x8C4653`, `0x8C46C7`). Captured `+0x38` of
/// info[0..5]: 1, 2, 3, 4, 4, 1.
pub const WORLD_PRIORITIES: [u16; 4] = [1, 2, 3, 4];

/// `hkpWorldCinfo::ContactPointGeneration` 2, `CONTACT_POINT_REJECT_MANY`.
pub const CONTACT_POINT_REJECT_MANY: u8 = 2;
/// cinfo `+0xBD` simulationType 3, which the game writes at `0x4134E4`.
pub const SIMULATION_TYPE_MULTITHREADED: u8 = 3;

/// One collision-quality info record (`dispatcher + 0x1C60 + 0x40·i`, built by `FUN_008C4430`), every word the
/// builder writes. Bytes `+0x3B`..`+0x3F` are not written by it (0 in every capture).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityInfo {
    /// `+0x00`: the tolerance.
    pub w00: f32,
    /// `+0x04`: the add-new-point threshold when dimA + dimB = 4 (read at `0x92A784`).
    pub create_4d_contact: f32,
    /// `+0x08`: the add-new-point threshold otherwise (`0x92A789`).
    pub create_contact: f32,
    /// `+0x0C`: the refresh-only gate (`0x901678`).
    pub manifold_tim_distance: f32,
    /// `+0x10`: the continuous flag (int), read at `0x90156B` and in the TIM machines.
    pub use_continuous_physics: i32,
    /// `+0x14`: the 1n machine's reset distance factor (`0x90CB26`); the continuous process's `0x9015CA`.
    pub min_separation: f32,
    /// `+0x18`: the continuous process's `0x9015DB`.
    pub w18: f32,
    pub w1c: f32,
    pub w20: f32,
    /// `+0x24`, `+0x28`: the continuous process's `0x901618`, `0x901621`.
    pub w24: f32,
    pub w28: f32,
    pub w2c: f32,
    pub w30: f32,
    pub w34: f32,
    /// `+0x38`: the constraint priority; the contact manager's ctor passes it to `0x8E49B0`, which keeps the low
    /// byte (`0x8D46BB`, `0x8E49B0`).
    pub constraint_priority: u16,
    /// `+0x3A`: p + 0x1B, cinfo `+0x90` (`0x8C4451`, `0x8C4463`).
    pub b3a: u8,
}

impl QualityInfo {
    /// The record's 64 bytes as they sit in the dispatcher.
    pub fn to_bytes(&self) -> [u8; 64] {
        let words = [
            self.w00.to_bits(),
            self.create_4d_contact.to_bits(),
            self.create_contact.to_bits(),
            self.manifold_tim_distance.to_bits(),
            self.use_continuous_physics as u32,
            self.min_separation.to_bits(),
            self.w18.to_bits(),
            self.w1c.to_bits(),
            self.w20.to_bits(),
            self.w24.to_bits(),
            self.w28.to_bits(),
            self.w2c.to_bits(),
            self.w30.to_bits(),
            self.w34.to_bits(),
            u32::from(self.constraint_priority) | u32::from(self.b3a) << 16,
            0,
        ];
        let mut out = [0u8; 64];
        for (i, w) in words.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    /// The low byte of `+0x38`, the priority `0x8E49B0` stores.
    pub fn priority_byte(&self) -> u8 {
        self.constraint_priority.to_le_bytes()[0]
    }
}

/// The ToI words of one continuous record (`0x8C4562`..`0x8C45D3`, `0x8C45E6`..`0x8C4657`,
/// `0x8C4675`..`0x8C46CB`): `+0x14`, `+0x18`, `+0x24`, `+0x28`, `+0x2C`, `+0x30` as f32 bits, and the f64 bits of
/// the `+0x34` dividend.
struct ContinuousWords {
    w: [u32; 6],
    dividend_34: u64,
}

/// info[1] from `[0xBEB65C]`, `[0xB58160]`, `[0xBEAE94]`, `[0xB5815C]`, `[0xB58158]`, `[0xBEB6F4]`, `f64 [0xB58150]`.
const INFO1_WORDS: ContinuousWords = ContinuousWords { w: [0xBF19_999A, 0xBE4C_CCCC, 0xBE99_999A, 0xBE0F_5C28, 0x3D2C_0830, 0x3E4C_CCCC], dividend_34: 0x3FD9_9999_8000_0000 };
/// info[2] from `[0xB5814C]`, `[0xB58148]`, `[0xBEAC14]`, `[0xB58144]`, `[0xB58140]`, `[0xBEADE0]`, `f64 [0xB58138]`.
const INFO2_WORDS: ContinuousWords = ContinuousWords { w: [0xBF00_0000, 0xBE2A_AAAB, 0xBE80_0000, 0xBDEE_EEEF, 0x3D0F_5C29, 0x3E2A_AAAB], dividend_34: 0x3FC5_5555_6000_0000 };
/// info[3] from `[0xBEB8F4]`, `[0xB58130]`, `[0xB5812C]`, `[0xB58128]`, `[0xB58124]`, `[0xB58120]`, `f64 [0xB58118]`.
const INFO3_WORDS: ContinuousWords = ContinuousWords { w: [0xBECC_CCCD, 0xBD01_58ED, 0xBE4C_CCCD, 0xBCB5_1618, 0x3BD9_4DB7, 0x3D01_58ED], dividend_34: 0x3FA0_2B1D_A000_0000 };

/// The dispatcher's quality infos: the six records at `+0x1C60` and the two words `FUN_008C4430` stores first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityInfos {
    pub infos: [QualityInfo; 6],
    /// `+0x1E40`: p + 0xC (`0x8C444B`).
    pub dispatcher_1e40: f32,
    /// `+0x1E44`: p + 0x8 (`0x8C443B`).
    pub dispatcher_1e44: f32,
}

impl QualityInfos {
    /// The info a quality byte v of the table selects: info[v − 1] (`FUN_009090C0` `0x1C20 + v·0x40`, the contact
    /// manager's ctor `0x1C58 + v·0x40`). v = 0 makes no agent, so no caller asks for it.
    pub fn for_quality(&self, v: u8) -> &QualityInfo {
        &self.infos[usize::from(v) - 1]
    }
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
    /// p[3]: cinfo `+0x5C` (`0x8D9B1C`), the divisor of the continuous records' `+0x1C`, `+0x20`, `+0x34`.
    pub cinfo_5c: f32,
    /// p + 0x10..0x16 ([`WORLD_PRIORITIES`]).
    pub priorities: [u16; 4],
    /// Byte `+0x18`: cinfo `+0xBD` simulationType ≥ 2 (`0x8D9AF0`, `0x8D9B05`); set, info[1..3] are continuous.
    pub continuous: bool,
    /// Byte `+0x19`: cinfo `+0x70` contactPointGeneration == 2.
    pub reject_many: bool,
    /// Byte `+0x1A`: contactPointGeneration ≥ 1.
    pub contact_point_generation_nonzero: bool,
    /// Byte `+0x1B`: cinfo `+0x90` (`0x8D9B2C`).
    pub cinfo_90: u8,
}

impl QualityInputs {
    /// The world constructor's derivation (`0x8D9AA7`..`0x8D9B5E`): |g| = f32(√f32((g.x·g.x + g.y·g.y)
    /// + g.z·g.z)), replaced by 9.81 when it compares equal to 0; the cinfo words as they are.
    pub fn new(gravity: [f32; 4], tolerance: f32, expected_min_psi_delta_time: f32, cinfo_5c: f32, simulation_type: u8, contact_point_generation: u8, cinfo_90: u8) -> QualityInputs {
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
            cinfo_5c,
            priorities: WORLD_PRIORITIES,
            continuous: simulation_type >= 2,
            reject_many: contact_point_generation == CONTACT_POINT_REJECT_MANY,
            contact_point_generation_nonzero: contact_point_generation >= 1,
            cinfo_90,
        }
    }

    /// The opening level's world ([`havok_contact/README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/README.md) §3): gravity (0, −9, 0), tolerance the cinfo
    /// default `0x3DCCCCCD` (`0xB11FD8`), expectedMinPsiDeltaTime the cinfo default 1/30 (`0xBEAB14`), cinfo
    /// `+0x5C` the cinfo default 200 (`0xB58A1C`, captured at dispatcher `+0x1E40`), simulationType 3,
    /// contactPointGeneration REJECT_MANY, cinfo `+0x90` 0 (captured at every record's `+0x3A`).
    pub fn opening_level() -> QualityInputs {
        QualityInputs::new(
            [0.0, -9.0, 0.0, 0.0],
            f32::from_bits(0x3DCC_CCCD),
            f32::from_bits(0x3D08_8889),
            f32::from_bits(0x4348_0000),
            SIMULATION_TYPE_MULTITHREADED,
            CONTACT_POINT_REJECT_MANY,
            0,
        )
    }

    /// Quality info[0] (`dispatcher + 0x1C60`) as `FUN_008C4430` writes it (`0x8C4454`..`0x8C4503`):
    /// f = f32(((p0·0.5)·p2)·p2); +0x00, +0x04 = tol; +0x08 = f32(f·−1.0) when byte +0x1A is set, else tol;
    /// +0x0C = f32(f·−2.0) when byte +0x19 is set, else tol; +0x10 = 0; +0x14, +0x18 = f32 `0xE02D78EC`;
    /// +0x1C, +0x20, +0x34 = 1.0; +0x24, +0x28 = f32 `[0xB58178]`; +0x2C = f32(|f64 `[0xB58170]`|);
    /// +0x30 = f32 `[0xBEAB40]`; +0x38 = p + 0x10; +0x3A = p + 0x1B.
    pub fn info0(&self) -> QualityInfo {
        let f = st(((ld(self.gravity_length) * HALF) * ld(self.expected_min_psi_delta_time)) * ld(self.expected_min_psi_delta_time));
        QualityInfo {
            w00: self.tolerance,
            create_4d_contact: self.tolerance,
            create_contact: if self.contact_point_generation_nonzero { st(ld(f) * CREATE_CONTACT_FACTOR) } else { self.tolerance },
            manifold_tim_distance: if self.reject_many { st(MANIFOLD_TIM_FACTOR * ld(f)) } else { self.tolerance },
            use_continuous_physics: 0,
            min_separation: f32::from_bits(MIN_SEPARATION_BITS),
            w18: f32::from_bits(MIN_SEPARATION_BITS),
            w1c: 1.0,
            w20: 1.0,
            w24: f32::from_bits(INFO0_24_BITS),
            w28: f32::from_bits(INFO0_24_BITS),
            w2c: st(f64::from_bits(INFO0_2C_BITS).abs()),
            w30: f32::from_bits(INFO0_30_BITS),
            w34: 1.0,
            constraint_priority: self.priorities[0],
            b3a: self.cinfo_90,
        }
    }

    /// A continuous record: a copy of info[0] (`rep movs`) with the ToI words written when byte +0x18 is set; with
    /// it clear the copy stays as it is (the two dividends are popped, `0x8C46D4`).
    fn continuous_info(&self, info0: &QualityInfo, words: &ContinuousWords, priority: u16) -> QualityInfo {
        if !self.continuous {
            return *info0;
        }
        let v = ld(self.cinfo_5c);
        let bits = |i: usize| f32::from_bits(words.w[i]);
        QualityInfo {
            use_continuous_physics: 1,
            min_separation: bits(0),
            w18: bits(1),
            w1c: st(f64::from_bits(DIVIDEND_1C_BITS) / v),
            w20: st(f64::from_bits(DIVIDEND_20_BITS) / v),
            w24: bits(2),
            w28: bits(3),
            w2c: bits(4),
            w30: bits(5),
            w34: st(f64::from_bits(words.dividend_34) / v),
            constraint_priority: priority,
            ..*info0
        }
    }

    /// Every record `FUN_008C4430` writes (`0x8C4430`..`0x8C46F0`): info[0]; info[5] = info[0] with `+0x0C`, `+0x04`,
    /// `+0x08` = tol (`0x8C44D3`, `0x8C4535`..`0x8C4544`); info[1..3] continuous copies of info[0] (`+0x00` of
    /// info[3] rewritten with tol, `0x8C4664`); info[4] = info[3] with `+0x0C`, `+0x08` = tol (`0x8C46D8`..`0x8C46F0`).
    pub fn infos(&self) -> QualityInfos {
        let tol = self.tolerance;
        let info0 = self.info0();
        let info1 = self.continuous_info(&info0, &INFO1_WORDS, self.priorities[1]);
        let info2 = self.continuous_info(&info0, &INFO2_WORDS, self.priorities[2]);
        let info3 = QualityInfo { w00: tol, ..self.continuous_info(&info0, &INFO3_WORDS, self.priorities[3]) };
        let info4 = QualityInfo { create_contact: tol, manifold_tim_distance: tol, ..info3 };
        let info5 = QualityInfo { create_4d_contact: tol, create_contact: tol, manifold_tim_distance: tol, ..info0 };
        QualityInfos { infos: [info0, info1, info2, info3, info4, info5], dispatcher_1e40: self.cinfo_5c, dispatcher_1e44: self.expected_min_psi_delta_time }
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
/// (`FUN_008FDA80`'s `local_30a0`), 256 whole points. `FUN_008FDA80` has no test of the write pointer against it: what
/// bounds an entry's points is its one contact manager, whose addContactPoint `0x8D3DA0` refuses a point once the atom
/// would pass maxNumContactPoints − 2 (0x1400 bytes / the properties' stride 0x14 = 256), and
/// a point is written past the cursor only with an id that manager gave.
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
    ///
    /// The exe's agents store at the pointer and advance it with no test (`0x8B22FC`..`0x8B230F`), and nothing in
    /// `FUN_008FDA80` handles a full buffer: neither does this. See [`OUTPUT_CAPACITY`] for why it is not reached.
    pub fn push(&mut self, p: OutputPoint) {
        self.points.push(p);
    }
}

/// The contact manager slots the convex-vs-triangle agent calls (`convex_triangle.md` §7).
pub trait ContactMgr {
    /// Slot `+0x0C` addContactPoint `0x8D3DA0` (cdA, cdB, input, output, gskCache, cp): answers the
    /// new point's id, or 0xFFFF when the manager refuses it.
    fn add_contact_point(&mut self, point: &ContactPoint) -> u16;
    /// Slot `+0x14` removeContactPoint `0x8D4180` (id zero-extended, constraint owner). The owner is an
    /// `hkpConstraintOwner`: the process output's `+0x04` (the deferred owner `FUN_008FDA80` puts there) from an agent's
    /// process, the island from a destroy. The manager hands it to the removed listeners and, when `0x8D4070` answers no
    /// point left, calls its slot `+0x10` with the manager's constraint instance (`0x8D4237`..`0x8D4246`). The port has
    /// no argument for it: [`super::entities::Entities::remove_contact_point`] records that call
    /// ([`super::entities::OwnerCall::Remove`]) and the world, which is the owner, makes it
    /// ([`super::havok_world::HavokWorld`]). `0x8D4070` also takes the point's solver-buffer sizes off the owner
    /// (`0x8D410C`), which only size the exe's buffers and are not kept ([`super::contact`]).
    fn remove_contact_point(&mut self, id: u16);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The write pointer only advances (`0x8B230F`): a push past the exe's buffer does not stop the game.
    #[test]
    fn a_push_past_the_exes_buffer_keeps_the_point() {
        let point = ContactPoint { position: [0.0; 4], separating_normal: [0.0; 4] };
        let mut output = ProcessOutput::default();
        for id in 0..=OUTPUT_CAPACITY as u32 {
            output.push(OutputPoint { point, id });
        }
        assert_eq!(output.points.len(), OUTPUT_CAPACITY + 1);
        assert_eq!(output.points[OUTPUT_CAPACITY].id, OUTPUT_CAPACITY as u32);
    }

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

    /// Dispatcher `0x2021D930` `+0x1C60`..`+0x1E48` in all five captures of `updated-chris-exports` (identical; the
    /// read is `handoff/parity/ws-quality1/q1_capture_quality_infos.txt`): the six records, the 0x60 bytes
    /// `+0x1DE0`..`+0x1E40` the builder does not write, and `+0x1E40`, `+0x1E44`.
    const CAPTURED_RECORDS: [u32; 96] = [
        0x3DCC_CCCD, 0x3DCC_CCCD, 0xBBA3_D70B, 0xBC23_D70B, 0x0000_0000, 0xE02D_78EC, 0xE02D_78EC, 0x3F80_0000,
        0x3F80_0000, 0xDF0A_C723, 0xDF0A_C723, 0x5E8A_C723, 0x7F7F_FFEE, 0x3F80_0000, 0x0000_0001, 0x0000_0000,
        0x3DCC_CCCD, 0x3DCC_CCCD, 0xBBA3_D70B, 0xBC23_D70B, 0x0000_0001, 0xBF19_999A, 0xBE4C_CCCC, 0x3CCC_CCCD,
        0x37D1_B717, 0xBE99_999A, 0xBE0F_5C28, 0x3D2C_0830, 0x3E4C_CCCC, 0x3B03_126E, 0x0000_0002, 0x0000_0000,
        0x3DCC_CCCD, 0x3DCC_CCCD, 0xBBA3_D70B, 0xBC23_D70B, 0x0000_0001, 0xBF00_0000, 0xBE2A_AAAB, 0x3CCC_CCCD,
        0x37D1_B717, 0xBE80_0000, 0xBDEE_EEEF, 0x3D0F_5C29, 0x3E2A_AAAB, 0x3A5A_740E, 0x0000_0003, 0x0000_0000,
        0x3DCC_CCCD, 0x3DCC_CCCD, 0xBBA3_D70B, 0xBC23_D70B, 0x0000_0001, 0xBECC_CCCD, 0xBD01_58ED, 0x3CCC_CCCD,
        0x37D1_B717, 0xBE4C_CCCD, 0xBCB5_1618, 0x3BD9_4DB7, 0x3D01_58ED, 0x3925_908C, 0x0000_0004, 0x0000_0000,
        0x3DCC_CCCD, 0x3DCC_CCCD, 0x3DCC_CCCD, 0x3DCC_CCCD, 0x0000_0001, 0xBECC_CCCD, 0xBD01_58ED, 0x3CCC_CCCD,
        0x37D1_B717, 0xBE4C_CCCD, 0xBCB5_1618, 0x3BD9_4DB7, 0x3D01_58ED, 0x3925_908C, 0x0000_0004, 0x0000_0000,
        0x3DCC_CCCD, 0x3DCC_CCCD, 0x3DCC_CCCD, 0x3DCC_CCCD, 0x0000_0000, 0xE02D_78EC, 0xE02D_78EC, 0x3F80_0000,
        0x3F80_0000, 0xDF0A_C723, 0xDF0A_C723, 0x5E8A_C723, 0x7F7F_FFEE, 0x3F80_0000, 0x0000_0001, 0x0000_0000,
    ];
    /// `+0x1E40`, `+0x1E44` of the same read.
    const CAPTURED_1E40: [u32; 2] = [0x4348_0000, 0x3D08_8889];

    /// Every quality info record `FUN_008C4430` builds for the opening level, byte for byte against the captures.
    #[test]
    fn every_quality_info_reproduces_the_captured_records() {
        let infos = QualityInputs::opening_level().infos();
        for (i, info) in infos.infos.iter().enumerate() {
            let words: Vec<u32> = info.to_bytes().chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
            assert_eq!(words, CAPTURED_RECORDS[i * 16..i * 16 + 16], "info[{i}] at dispatcher +0x{:X}", 0x1C60 + 0x40 * i);
        }
        assert_eq!([infos.dispatcher_1e40.to_bits(), infos.dispatcher_1e44.to_bits()], CAPTURED_1E40);
    }

    /// The table's values select the records: v → info[v − 1], with info[v − 1] `+0x38` the priority the contact
    /// manager's ctor reads at `0x1C58 + v·0x40` (captured 1, 2, 3, 4, 4 for v = 1..5).
    #[test]
    fn each_table_value_selects_its_record() {
        let infos = QualityInputs::opening_level().infos();
        let priorities: Vec<u8> = (1..=5).map(|v| infos.for_quality(v).priority_byte()).collect();
        assert_eq!(priorities, [1, 2, 3, 4, 4]);
        let continuous: Vec<i32> = (1..=5).map(|v| infos.for_quality(v).use_continuous_physics).collect();
        assert_eq!(continuous, [0, 1, 1, 1, 1]);
        assert!(COLLISION_QUALITY_TABLE.iter().all(|&v| v <= 5));
    }

    /// With simulationType < 2 the builder skips every ToI write (`0x8C455C`, `0x8C45E4`, `0x8C4673`): info[1] and
    /// info[2] are info[0], info[3] is info[0], info[4] info[0] with tol at `+0x08`, `+0x0C`.
    #[test]
    fn a_discrete_world_builds_discrete_records() {
        let p = QualityInputs::opening_level();
        let infos = QualityInputs { continuous: false, ..p }.infos();
        let i0 = infos.infos[0];
        assert_eq!(infos.infos[1], i0);
        assert_eq!(infos.infos[2], i0);
        assert_eq!(infos.infos[3], i0);
        assert_eq!(infos.infos[4], QualityInfo { create_contact: p.tolerance, manifold_tim_distance: p.tolerance, ..i0 });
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
