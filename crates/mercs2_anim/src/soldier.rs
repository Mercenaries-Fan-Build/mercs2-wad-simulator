//! The soldier stance-locomotion node `LandMovement` (vtable `0xBD2FE0`, `0x1610` bytes): the node every Upright human
//! without the Civ label gets, the hero on foot among them (`blend_graph.md` §2 of the NPC-actors notes,
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/blend_graph.md>).
//!
//! Ported from the exe's bytes: the constructor `0x73A130` ([`LandMovement::new`]), Init `0x73B550` ([`LandMovement::init`])
//! with the lookup cache `0x740880` ([`LookupCache`]), the masks `0x7381D0`, Hand Fixup's Init `0x748750`
//! ([`HandFixup::init`]) and the mode entries Init runs. Gated by `tests/soldier_ctor_gates.rs` (gate A8: `0x73A130` in the
//! notes emulator, `gates/a8_soldier_ctor_emu.py`, equal to the new-game capture's 28 never-owned pool nodes on every
//! defined bit) and `tests/soldier_init_gates.rs` (gate A9: `0x689790` → `0x689B90` → the pool → Init run in the notes
//! emulator on the mid-mission capture's twelve live soldiers and its hero, on a recycled and a fresh node, with the
//! cache hitting and missing, `gates/a9_soldier_init_emu.py`). The per-frame Update `0x73CC40` is [`crate::soldier_update`].
//! The node's Evaluate is [`LandMovement::evaluate`]: the Result `0x73A0E0` pulls the graph ([`Pull`]). Hand Fixup's Evaluate
//! runs the flag bytes 0x00, 0x04 and 0x24 ([`HandFixup::evaluate`]); its other blocks are unported and come back as
//! [`SoldierEvalError::Unported`]. The Subtract (`0xBD3520`) node is [`crate::graph::Subtract`].
//!
//! The graph: 39 samplers feed ten blends; two Subtract nodes take the aim pose relative to its reference; the blend
//! "MoveAim" (`+0x11B8`) mixes movement, loose movement, aim and the no-aim additive; Hand Fixup, the blend "PostIK", the
//! root fixup, Foot Placement and the Result follow. A node is named by its offset in the `0x1610` bytes; a blend track's
//! source is the offset of the node feeding it. The node keeps the address of each of its blend tracks in its own words
//! ([`TRACK_FIELDS`]: `+0x11A8` is the MoveAim track fed by the aim blend, whose full weight the aim bit `0x74054E` tests).

use crate::foot_placement::{EntityTransform, FootPlacement};
use crate::graph::{AnimAsset, Blend, BonePose, BoneTable, ClipLookup, GlobalSrt, PoseRef, Sampler, SamplerReference, Subtract, TRACK_FADING_IN};
use crate::ik::{solve_two_joints, TwoJointsSetup};
use crate::pose::{ld, quat_axis_angle, quat_set_mul, quat_twist_angle, st, HkaPose};
use mercs2_core::random::Lcg;
use std::rc::Rc;
use mercs2_formats::anim_select::{LookupRow, EQUIPMENT_BARE, NONE_SENTINEL};

/// The node's size in bytes (`0x84AC20(0x1610, 1)` at `0x248B957`).
pub const NODE_SIZE: u32 = 0x1610;

/// The samplers (`0xBD3330`, `0x50` bytes) by node offset, in constructor order: the inline ones `0x73A1AE..0x73A902`, then
/// the `0x743F20` calls `0x73A96A..0x73AB61`.
pub const SAMPLERS: [u32; 39] = [
    0x3C, 0x8C, 0xDC, 0x12C, 0x17C, 0x1CC, 0x21C, 0x26C, 0x2BC, // bank A
    0x3A4, 0x3F4, 0x444, 0x494, 0x4E4, 0x534, 0x584, 0x5D4, 0x624, // bank A reference
    0x70C, 0x75C, 0x7AC, 0x7FC, 0x84C, 0x89C, 0x8EC, // loose movement
    0x9CC, 0xA1C, 0xA6C, 0xABC, // sweep low
    0xB90, 0xBE0, 0xC30, 0xC80, // sweep mid
    0xD54, 0xDA4, 0xDF4, 0xE44, // sweep high
    0x104C, 0x109C,
];

/// One blend of the node: its offset, the name the constructor passes (`0x738420`'s stacked argument), its track count and the
/// nodes feeding its tracks in slot order, and the slots whose mode is 1 (`(flags & 0xF9) | 1`).
pub struct BlendSpec {
    pub offset: u32,
    pub name: &'static str,
    pub sources: &'static [u32],
    pub mode1: &'static [usize],
    /// The node word holding the address of track 0; track `i` at `+4 * i`.
    pub track_field: u32,
}

/// The blends in constructor order (`0x738420` at `0x73A543`, `0x73A95A`, `0x73A9DE`, `0x73AA32`, `0x73AA86`, `0x73AADA`,
/// `0x73AAEE`, `0x73AB41`, `0x73ABB4`, `0x73ABC8`, `0x73ABE9`), with the add-track (`0x7385A0`) and connect (`0x7369E0`) calls
/// of `0x73ADDF..0x73B4BC`.
pub const BLENDS: [BlendSpec; 11] = [
    BlendSpec {
        offset: 0x30C,
        name: "AimMovementNodes",
        sources: &[0x3C, 0x8C, 0xDC, 0x12C, 0x17C, 0x1CC, 0x21C, 0x26C, 0x2BC],
        mode1: &[],
        track_field: 0x380,
    },
    BlendSpec {
        offset: 0x674,
        name: "AimReferenceNodes",
        sources: &[0x3A4, 0x3F4, 0x444, 0x494, 0x4E4, 0x534, 0x584, 0x5D4, 0x624],
        mode1: &[],
        track_field: 0x6E8,
    },
    BlendSpec {
        offset: 0x93C,
        name: "LooseMovementNodes",
        sources: &[0x70C, 0x75C, 0x7AC, 0x7FC, 0x84C, 0x89C, 0x8EC],
        mode1: &[],
        track_field: 0x9B0,
    },
    BlendSpec { offset: 0xB0C, name: "AimNodes_SweepLow", sources: &[0x9CC, 0xA1C, 0xA6C, 0xABC], mode1: &[], track_field: 0xB80 },
    BlendSpec { offset: 0xCD0, name: "AimNodes_SweepMid", sources: &[0xB90, 0xBE0, 0xC30, 0xC80], mode1: &[], track_field: 0xD44 },
    BlendSpec { offset: 0xE94, name: "AimNodes_SweepHigh", sources: &[0xD54, 0xDA4, 0xDF4, 0xE44], mode1: &[], track_field: 0xF08 },
    BlendSpec { offset: 0xF18, name: "AimNodes_StaticSweep", sources: &[0xB0C, 0xCD0, 0xE94], mode1: &[], track_field: 0xF8C },
    BlendSpec { offset: 0xFD0, name: "AimNodes", sources: &[0xF18, 0xF98], mode1: &[1], track_field: 0x1044 },
    BlendSpec { offset: 0x1124, name: "TTNoAimNodes", sources: &[0x104C, 0x10EC], mode1: &[1], track_field: 0x1198 },
    BlendSpec { offset: 0x11B8, name: "MoveAim", sources: &[0x30C, 0x93C, 0xFD0, 0x1124], mode1: &[], track_field: 0x11A0 },
    BlendSpec { offset: 0x13F0, name: "PostIK", sources: &[0x1230, 0x11B8], mode1: &[], track_field: 0x11B0 },
];

/// The Subtract nodes (`0xBD3520`): offset and the nodes on input ports 0 and 1 (`0x73B2BF..0x73B2EA`, `0x73B34D..0x73B374`).
pub const SUBTRACTS: [(u32, [u32; 2]); 2] = [(0xF98, [0x30C, 0x674]), (0x10EC, [0x75C, 0x109C])];
/// Hand Fixup (`0x7484D0`, vtable `0xBD3580`) at `+0x1230`: input 0 MoveAim, input 1 the mid sweep (`0x73B440..0x73B47A`).
pub const HAND_FIXUP: (u32, [u32; 2]) = (0x1230, [0x11B8, 0xCD0]);
/// GlobalSRT Fixup (Evaluate `0x744120`, vtable `0xBD33A8` slot 2, PROVEN by main from `.rdata`) at `+0x1464`, fed by PostIK (`0x73B4C1`).
pub const GLOBAL_SRT: (u32, u32) = (0x1464, 0x13F0);
/// Foot Placement (`0x744B70`) at `+0x14C4`: both inputs the root fixup (`0x73B4E0..0x73B51A`).
pub const FOOT: (u32, [u32; 2]) = (0x14C4, [0x1464, 0x1464]);
/// The Result (vtable `0xBD2E00`, `0x73AC0A..0x73AC37`) at `+0x1534`, fed by Foot Placement (`0x73B51F`); the node's output
/// (`+0x28`, `0x73B545`).
pub const RESULT: (u32, u32) = (0x1534, 0x14C4);

/// The node words that hold a blend track's address: `(word offset, blend offset, slot)`, from [`BLENDS`]' `track_field`s.
pub fn track_fields() -> Vec<(u32, u32, usize)> {
    BLENDS.iter().flat_map(|b| (0..b.sources.len()).map(move |i| (b.track_field + 4 * i as u32, b.offset, i))).collect()
}

/// One of Hand Fixup's two `0x40`-byte blocks (`+0x60` and `+0xA0`), as the constructor leaves them. What Hand Fixup does
/// with them (Init `0x748750`, Evaluate) is not ported, so the fields carry their offsets, not meanings.
#[derive(Clone, Debug, PartialEq)]
pub struct HandFixupBlock {
    /// `+0x00..+0x05`: three words of `0xFFFF`.
    pub bones: [u16; 3],
    /// `+0x10..+0x1C`: the four floats at `0xB132F0` (all 0.0).
    pub v10: [f32; 4],
    /// `+0x20`: `-1.0` (`[0xDFDB5C]`).
    pub f20: f32,
    /// `+0x24..+0x2C`: 1.0.
    pub v24: [f32; 3],
    /// `+0x30..+0x3C`: the four floats at `0xB132F0` again.
    pub v30: [f32; 4],
}

/// The Hand Fixup node's state as `0x7484D0` constructs it (`0x7484D0..0x748723`) and Init `0x748750` sets it.
#[derive(Clone, Debug, PartialEq)]
pub struct HandFixup {
    /// `+0x38..+0x44`: the skeleton table's values (`0x8242B0`, else `+0x24`) of the bones [`HAND_FIXUP_BONES`]; Init only
    /// (the constructor leaves them as the allocator handed them out: held as 0).
    pub bones_38: [u32; 4],
    /// `+0x48`, `+0x4C`: 0 (the constructor; Init writes its `eax` / `ecx`, both 0 from `0x73BC5C`).
    pub w48: [u32; 2],
    /// `+0x50`, `+0x54`: `0xE68BCD4D`, `0xA99F98B3` (Init, `0x748B62`).
    pub w50: [u32; 2],
    /// `+0x58`, `+0x5C`: the reference pose's twist about x ([`crate::pose::quat_twist_angle`]) of bone `+0x40` minus that
    /// of bone `+0x38`, and of bone `+0x44` minus bone `+0x3C` (Init `0x748A5C..0x748B5D`).
    pub twist: [f32; 2],
    /// `+0x60` and `+0xA0`.
    pub blocks: [HandFixupBlock; 2],
    /// `+0xE0`: 0.
    pub b_e0: u8,
    /// `+0xE4..+0xEC`: 0.0.
    pub v_e4: [f32; 3],
    /// `+0xF0`: `add [eax+0xF0], 1` on memory `0x84AC20` does not clear (retail-defect catalog #88): held as the zeroed
    /// memory's 1.
    pub counter_f0: u32,
    /// `+0xF4..+0x100`: (0, 0, 0, 1).
    pub q_f4: [f32; 4],
    /// `+0x190..+0x198`: 0.0.
    pub v_190: [f32; 3],
    /// `+0x19C`: as `+0xF0` (catalog #88).
    pub counter_19c: u32,
    /// `+0x1A0..+0x1AC`: (0, 0, 0, 1).
    pub q_1a0: [f32; 4],
    /// `+0x1B0`, `+0x1B1`: 0.
    pub b_1b0: [u8; 2],
    /// Input port 1 (`+0x30`, vtable `+0x10` = `0x7460F0`): the node feeding it, by node offset. The constructor connects the
    /// mid sweep ([`HAND_FIXUP`]); the aim entries connect it again (`0x7400B0`) or connect the sampler `+0x104C`
    /// (`0x7405E0`) through `0x7369E0`. Init leaves it as it was.
    pub in1: u32,
}

impl HandFixup {
    /// `0x7484D0`.
    pub fn constructed() -> HandFixup {
        let block = HandFixupBlock { bones: [0xFFFF; 3], v10: [0.0; 4], f20: -1.0, v24: [1.0; 3], v30: [0.0; 4] };
        HandFixup {
            bones_38: [0; 4],
            w48: [0; 2],
            w50: [0; 2],
            twist: [0.0; 2],
            blocks: [block.clone(), block],
            b_e0: 0,
            v_e4: [0.0; 3],
            counter_f0: 1,
            q_f4: [0.0, 0.0, 0.0, 1.0],
            v_190: [0.0; 3],
            counter_19c: 1,
            q_1a0: [0.0, 0.0, 0.0, 1.0],
            b_1b0: [0; 2],
            in1: HAND_FIXUP.1[1],
        }
    }

    /// Init `0x748750(skeleton, byte)` (`eax` = `ecx` = 0 from the soldier Init): the flags clear (`+0x1C &= 0x87`), `+0x48`
    /// / `+0x4C` = 0, `+0xE0` = `byte`, `+0xE4..` zero and `+0xF4` the identity, `+0x19C` + 1, `+0x190..` zero and `+0x1A0`
    /// the identity, `+0x1B0` / `+0x1B1` = 0; the four bones [`HAND_FIXUP_BONES`] into `+0x38..+0x44`; each block's bones
    /// (block 0 `+0x60`: [`HAND_FIXUP_BLOCK_BONES`]`[0]` and the low word of `+0x38`; block 1 `+0xA0`: `[1]` and `+0x3C`)
    /// with `(0, 0, 1, 0)` at `+0x10`, -1.0 at `+0x20` and 1.0 at `+0x24..+0x2C`; the two reference twists; `+0x50` / `+0x54`.
    ///
    /// `+0xF0` becomes one past `max(+0xF0, junk + 1)`, `junk` a stack slot (`[esp+0x24]`, read at `0x74876E`) nothing in the
    /// frame writes first (retail-defect catalog #90): held as 0. `reference_rotations` is the skeleton's reference pose
    /// rotations (`[[skeleton+4]+0x14] + 0x30 i + 0x10`); a bone value past it is an error naming the read (`0x748A58`: the
    /// exe reads whatever lies there, the missing value `0xFFFFFFFF` included).
    pub fn init(&mut self, byte: u8, bones: &BoneTable, reference_rotations: &[[f32; 4]]) -> Result<(), String> {
        const JUNK: u32 = 0;
        self.w48 = [0, 0];
        self.b_e0 = byte;
        self.counter_f0 = self.counter_f0.max(JUNK.wrapping_add(1)).wrapping_add(1);
        self.q_f4 = [0.0, 0.0, 0.0, 1.0];
        self.v_e4 = [0.0; 3];
        self.counter_19c = self.counter_19c.wrapping_add(1);
        self.q_1a0 = [0.0, 0.0, 0.0, 1.0];
        self.v_190 = [0.0; 3];
        self.b_1b0 = [0, 0];
        self.bones_38 = HAND_FIXUP_BONES.map(|h| bones.lookup(h));
        for (i, block) in self.blocks.iter_mut().enumerate() {
            let [a, b] = HAND_FIXUP_BLOCK_BONES[i];
            block.bones = [bones.lookup(a) as u16, bones.lookup(b) as u16, self.bones_38[i] as u16];
            block.v10 = [0.0, 0.0, 1.0, 0.0];
            block.f20 = -1.0;
            block.v24 = [1.0; 3];
        }
        let twist = |value: u32| -> Result<f32, String> {
            let q = reference_rotations.get(value as usize).ok_or_else(|| {
                format!("0x748A58: Hand Fixup bone value {value} past the {}-bone reference pose", reference_rotations.len())
            })?;
            Ok(crate::pose::quat_twist_angle(*q, [1.0, 0.0, 0.0, 0.0]))
        };
        let [b38, b3c, b40, b44] = self.bones_38;
        let (t38, t40) = (twist(b38)?, twist(b40)?);
        let (t3c, t44) = (twist(b3c)?, twist(b44)?);
        self.twist = [t40 - t38, t44 - t3c];
        self.w50 = [0xE68B_CD4D, 0xA99F_98B3];
        Ok(())
    }

    /// The flag-byte bits that route `0x746110` into a block this port does not run: `0x40` (`0x746206..0x74651F`, and
    /// `0x747E4E..0x748357` after the IK block), `0x01` (`0x74652D..0x7469A3`), `0x02` (`0x7469B1..0x746D91`), `0x08`
    /// (`0x746D9F..0x747184`), `0x10` (`0x747192..0x74757C`). Bits `0x04` and `0x20` are the rifle path ([`Self::evaluate`]).
    const BLOCK_BITS: u8 = 0x40 | 0x01 | 0x02 | 0x08 | 0x10;
    /// Flag bit `0x04` (`0x74757D`): the IK main body `0x747592..0x747CF5`.
    const IK_BIT: u8 = 0x04;
    /// Flag bit `0x20` on the `0x04` path (`0x747CF5`): the sub-block `0x747CFC..0x747E40`, which calls `0x879560` (not ported).
    const IK_SUB_BIT: u8 = 0x20;

    /// `0x746110 Evaluate`. The prefix builds pose A (`O = [esp+0x38]`, port 0's records) and pose B (`O = [esp+0x138]`, port 1's)
    /// with the constructor `0x8793F0` ([`HkaPose::from_local`]: local records copied, every flags word `MODEL_DIRTY`). Flag
    /// byte `0x04` runs the IK main body ([`Self::ik_main`]): it reads pose B, writes block 0's target and rotates pose A's
    /// bone `b1`. The tail ([`hand_fixup_out`], `0x748358..0x7484CD`) then builds the output from pose A, and the exe's
    /// `0x5921C0` on `this+0x190` advances the counter `+0x19C`, zeroes `v_190` and sets `q_1a0` to the identity.
    ///
    /// Errors (hard, not stand-ins): a byte with a block bit outside the `0x04` path ([`Self::BLOCK_BITS`]).
    ///
    /// Gates: A17 (`tests/hand_fixup_gates.rs`, the bare path on constructed poses, bytes 0x00 and 0x80) and the IK main body
    /// and the 0x20 sub-block on the mid-mission capture's live hand-fixup nodes (`tests/hand_fixup_ik_gates.rs`, bytes 0x04
    /// and 0x24).
    pub fn evaluate(&mut self, parents: &[i16], input0: &[BonePose], input1: &[BonePose]) -> Result<PoseRef, String> {
        self.evaluate_with_sub_block_scale(parents, input0, input1, sub_block_scaled)
    }

    /// [`Self::evaluate`] with the sub-block's angle-to-scale step passed as `scale` (`(twist[0], angle)` to the scaled value);
    /// [`Self::evaluate`] passes the exe's step, [`sub_block_scaled`]. The seam for the tampered-step gate
    /// (`tests/hand_fixup_ik_gates.rs`), not a second evaluation path: every other step is the one `evaluate` runs.
    #[doc(hidden)]
    pub fn evaluate_with_sub_block_scale(
        &mut self,
        parents: &[i16],
        input0: &[BonePose],
        input1: &[BonePose],
        scale: fn(f32, f32) -> f32,
    ) -> Result<PoseRef, String> {
        if self.b_e0 & Self::BLOCK_BITS != 0 {
            return Err(format!(
                "0x746110 Hand Fixup Evaluate with flag byte 0x{:02X}: its block (bits 0x{:02X} of [this+0xE0]) is not ported",
                self.b_e0,
                self.b_e0 & Self::BLOCK_BITS
            ));
        }
        let mut a = HkaPose::from_local(parents.to_vec(), input0)?;
        let mut b = HkaPose::from_local(parents.to_vec(), input1)?;
        if self.b_e0 & Self::IK_BIT != 0 {
            self.ik_main(&mut a, &mut b)?;
            if self.b_e0 & Self::IK_SUB_BIT != 0 {
                self.ik_sub_block(&mut a, scale)?;
            }
        }
        let out = hand_fixup_out(&mut a)?;
        self.counter_19c = self.counter_19c.wrapping_add(1);
        self.v_190 = [0.0; 3];
        self.q_1a0 = [0.0, 0.0, 0.0, 1.0];
        Ok(Rc::new(out))
    }

    /// The sub-block `0x747CFC..0x747E40` (flag bit `0x20` on the `0x04` path, `0x747CF5`), after the IK main body (listing
    /// `handoff/parity/ws-anim20/asm_sub_747CF5.txt`). Bone `b1 = [this+0x38]`'s local record is brought up to date
    /// (`0x747D2C..0x747DAE`); its twist about x, `0x88DDA0` ([`quat_twist_angle`]), is added to the reference twist
    /// `[this+0x58]` in 53 bits and scaled by `[0xBEB4E4]` = 1/256, stored as f32 (`0x747DCB..0x747DE0`). Then `0x879560` gives bone
    /// `b3 = [this+0x40]`'s local record for writing (`0x747DE4`, [`HkaPose::access_bone_local_space`]), and that record's
    /// rotation becomes `0x4240A0(1, 0, 0, 0; scaled)` = `0x88D400`, the axis-angle quaternion ([`quat_axis_angle`]) (`0x747E25..0x747E3E`).
    fn ik_sub_block(&mut self, a: &mut HkaPose, scale: fn(f32, f32) -> f32) -> Result<(), String> {
        let b1 = self.bones_38[0] as usize;
        let b3 = self.bones_38[2] as usize;
        a.bring_local_up_to_date(b1)?;
        let angle = quat_twist_angle(a.local[b1].rotation, [1.0, 0.0, 0.0, 0.0]);
        let scaled = scale(self.twist[0], angle);
        a.access_bone_local_space(b3)?;
        a.local[b3].rotation = quat_axis_angle([1.0, 0.0, 0.0, 0.0], scaled);
        Ok(())
    }

    /// The IK main body `0x747592..0x747CF5` (flag bit `0x04`), transliterated operation by operation from the listing
    /// (`handoff/parity/ws-anim17/ik_body.txt`): single-precision SSE with the asm's operand order and grouping. Pose B's model
    /// records of `b1 = [this+0x38]` (`rb1`) and `b2 = [this+0x3C]` (`rb2`) give block 0's target `[this+0x90..0x9C]` and the
    /// quaternion `q2` that pose A's record of `b1` takes after the two-joint solve `0x886240` (`0x747CA4`).
    ///
    /// Stack-slot identity (the asm's `esp` moves with every push, so the offsets name values, not raw frame slots):
    /// `[esp+0xA0..0xAC]` is the first product's operand, `[esp+0xD0..0xDC]` its result (`0x423F80` at `0x747A05`),
    /// `[esp+0xC0..0xCC]` the four corrected lanes `tx0..tx3`, `[esp+0x90..0x9C]` the target, `[esp+0xA0..0xAC]` again as the
    /// second product's result (`0x747C4D`), read back as `q2` at `0x747CBB`. The scale products the body stores at
    /// `[esp+0x70..0x7C]`, `[esp+0xB0..0xBC]` and `[esp+0xE0..0xEC]` are read by no later instruction of the block's `0x04`
    /// path, so they are not modelled.
    fn ik_main(&mut self, a: &mut HkaPose, b: &mut HkaPose) -> Result<(), String> {
        let b1 = self.bones_38[0] as usize;
        let b2 = self.bones_38[1] as usize;
        // The FP constants: `0xBEAA2C` = -0.0, `0xBBB99C` = 0.5, `0xB9B690` = 0.0, `0xB92874` = 2.0, `0xB9B664` = 1.0 (read from the exe).
        const CA: f32 = -0.0;
        const HALF: f32 = 0.5;
        const ZERO: f32 = 0.0;
        const TWO: f32 = 2.0;

        // Pose B's records: `0x8783B0` where the record's MODEL_DIRTY bit is set (`0x7475A0`, `0x7475D2`).
        let rb1 = b.bone_model(b1)?;
        let rb2 = b.bone_model(b2)?;

        // Block of `rb2` (`0x747601..0x74768F` and the lane sums to `0x7476B7..0x747773`).
        let [t0, t1, t2, t3] = rb2.translation;
        let [qx, qy, qz, w] = rb2.rotation;
        let hw = w * w - HALF;
        let (st0, st1, st2, st3) = (t0 * hw, t1 * hw, t2 * hw, t3 * hw);
        let dot = ((qz * t2) + (qy * t1)) + (qx * t0);
        let lane0p = (qx * dot) + st0;
        let lane1p = (qy * dot) + st1;
        let lane2p = (qz * dot) + st2;
        let lane3p = (w * dot) + st3;
        let cx = (qz * t1) - (qy * t2);
        let cy = (qx * t2) - (t0 * qz);
        let cz = (t0 * qy) - (qx * t1);
        let l0 = ((cx * w) + lane0p) * TWO;
        let l1 = ((w * cy) + lane1p) * TWO;
        let l2 = ((w * cz) + lane2p) * TWO;
        let l3 = ((w * ZERO) + lane3p) * TWO;
        let (tp0, tp1, tp2, tp3) = (CA - l0, CA - l1, CA - l2, CA - l3);

        // Block of `rb1` against the same `hw` (`0x747792..0x747A03`): the first product's operand `qa` and the lanes `tx`.
        let [u0, u1, u2, u3] = rb1.translation;
        let qa0 = CA - qx;
        let qa1 = CA - qy;
        let qa2 = CA - qz;
        let (s0, s1, s2, s3) = (u0 * hw, u1 * hw, u2 * hw, u3 * hw);
        let dd = ((qa2 * u2) + (qa1 * u1)) + (qa0 * u0);
        let p0 = (qa0 * dd) + s0;
        let p1 = (qa1 * dd) + s1;
        let p2 = (qa2 * dd) + s2;
        let p3 = (w * dd) + s3;
        let cz1 = (qa1 * u2) - (qa2 * u1);
        let cy1 = (qa2 * u0) - (qa0 * u2);
        let cz2 = (qa0 * u1) - (qa1 * u0);
        let lb0 = (w * cz1) + p0;
        let lb1 = (w * cy1) + p1;
        let lb2 = (w * cz2) + p2;
        let lb3 = (w * ZERO) + p3;
        let tx0 = (lb0 * TWO) + tp0;
        let tx1 = (lb1 * TWO) + tp1;
        let tx2 = (lb2 * TWO) + tp2;
        let tx3 = (lb3 * TWO) + tp3;
        // `0x423F80(qa, rb1.q)` at `0x747A05`.
        let q1 = quat_set_mul([qa0, qa1, qa2, w], rb1.rotation);

        // Pose A's record of `b2` (`0x747A15..0x747A9F`): `0x8783B0` where its MODEL_DIRTY bit is set.
        let ra2 = a.bone_model(b2)?;
        let [aqx, aqy, aqz, aw] = ra2.rotation;
        let [at0, at1, at2, at3] = ra2.translation;
        let hwa = aw * aw - HALF;
        let (sa0, sa1, sa2, sa3) = (hwa * tx0, hwa * tx1, hwa * tx2, hwa * tx3);
        let dota = ((aqy * tx1) + (aqz * tx2)) + (aqx * tx0);
        let lane3a = (aw * dota) + sa3;
        let lane2a = (aqz * dota) + sa2;
        let lane1a = (aqy * dota) + sa1;
        let lane0a = (aqx * dota) + sa0;
        let cax = (aqy * tx2) - (aqz * tx1);
        let cay = (aqz * tx0) - (aqx * tx2);
        let caz = (aqx * tx1) - (aqy * tx0);
        let ta0 = (((cax * aw) + lane0a) * TWO) + at0;
        let ta1 = at1 + (((aw * cay) + lane1a) * TWO);
        let ta2 = at2 + (((aw * caz) + lane2a) * TWO);
        let ta3 = at3 + (((aw * ZERO) + lane3a) * TWO);
        // `0x423F80(A.q_b2, q1)` at `0x747C4D`: the rotation written to pose A's `b1` after the solve.
        let q2 = quat_set_mul(ra2.rotation, q1);

        // Block 0's target (`0x747C5B..0x747C9C`), the two-joint solve on pose A (`0x747CA4`), then the rotation write
        // through `0x879E60(b1, propagate)` (`0x747CA9..0x747CF0`).
        self.blocks[0].v30 = [ta0, ta1, ta2, ta3];
        let setup = self.blocks[0].two_joints_setup();
        solve_two_joints(&setup, a)?;
        a.access_bone_model_space(b1, true)?.rotation = q2;
        Ok(())
    }
}

impl HandFixupBlock {
    /// Block `+0x60` / `+0xA0` read as the solver's setup record (`0x886240`'s argument, `[this+0x60]`): the bones at `+0..+4`,
    /// the hinge axis `+0x10`, the cosine clamps `+0x20` / `+0x24`, the gains `+0x28` / `+0x2C` and the target `+0x30`.
    pub fn two_joints_setup(&self) -> TwoJointsSetup {
        TwoJointsSetup {
            first: self.bones[0] as usize,
            second: self.bones[1] as usize,
            end: self.bones[2] as usize,
            hinge_axis: self.v10,
            cos_lower: self.f20,
            cos_upper: self.v24[0],
            first_gain: self.v24[1],
            second_gain: self.v24[2],
            end_target: self.v30,
        }
    }
}

/// The Hand Fixup epilogue's bone loop (`0x748390..0x74842B`, the output copy `0x74840E`). A bone whose LOCAL_DIRTY bit is
/// clear takes its local record. A bone whose bit is set takes its model record as its local record when it is a root
/// (`0x7483EF`), else `parent⁻¹ * model` (`0x440B50`, the SSE inverse compose), after the parent's model record is brought
/// up to date by `0x8783B0` when the parent's MODEL_DIRTY bit is set (`0x7483C5`). Every LOCAL_DIRTY bone then loses bit 0
/// (`0x7483FF`). The output is the local records in bone order.
fn hand_fixup_out(a: &mut HkaPose) -> Result<Vec<BonePose>, String> {
    let n = a.flags.len();
    let mut out = Vec::with_capacity(n);
    for b in 0..n {
        a.bring_local_up_to_date(b)?;
        out.push(a.local[b]);
    }
    Ok(out)
}

/// The bones Hand Fixup's Init looks up into `+0x38`, `+0x3C`, `+0x40`, `+0x44` (`0x74884C`, `0x748874`, `0x74889C`,
/// `0x7488C4`).
pub const HAND_FIXUP_BONES: [u32; 4] = [0xEB6F_1B2D, 0xD34F_7713, 0x0371_9EEF, 0x328C_1F25];
/// The two other bones of each Hand Fixup block (`0x7488EC`, `0x74891E`; `0x748984`, `0x7489B9`).
pub const HAND_FIXUP_BLOCK_BONES: [[u32; 2]; 2] = [[0xB2C9_CE63, 0xBEFC_09A2], [0x20F6_35D9, 0x23F6_F598]];

/// `[0xBEB4E4]`: the f32 0.666 (exe bytes `FA7E2A3F` at `0xBEB4E4`, `handoff/parity/ws-anim20/const_beb4e4_check.txt`).
const SUB_BLOCK_SCALE: f32 = f32::from_bits(0x3F2A_7EFA);

/// The sub-block's angle-to-scale step (`0x747DCB..0x747DE0`): `(twist[0] + angle) * [0xBEB4E4]` in 53 bits (`fld`, `fadd`,
/// `fmul`), stored as f32 (`fstp`). `twist0` is `[this+0x58]`, `angle` the twist of bone `b1`'s local rotation (`0x88DDA0`).
pub fn sub_block_scaled(twist0: f32, angle: f32) -> f32 {
    st((ld(twist0) + ld(angle)) * ld(SUB_BLOCK_SCALE))
}

/// The handle table the dispatcher passes the soldier node's Init (`0xCFFE58`, `0x689CD4`): 29 AnimationLookup handles
/// (bytes equal in the unpacked exe's `.data` and the captures).
pub const HANDLES: [u32; 29] = [
    0xE20D_8D5B, 0x5F0C_D0E3, 0x93C5_DE3A, 0x8ECE_17D0, 0x6114_9BC1, 0x13DE_8D5D, 0x9F4E_B947, 0x5CC7_7D41, 0xF71C_4238, 0xB99A_D3B3,
    0x695F_945A, 0x5AAC_9B8D, 0x2403_F715, 0x700D_4DE0, 0x0E10_BE02, 0x168D_8989, 0xF341_CF84, 0xB332_94EB, 0xEFD7_0F0A, 0x63F6_BAD5,
    0x0C11_CEA4, 0x8D9E_02A7, 0x69F3_3658, 0xE180_EA54, 0xB1CB_F7AD, 0x59EC_84C6, 0xB011_E74F, 0xDAF1_C53A, 0x3024_FD38,
];
/// The address of [`HANDLES`], which the lookup cache key takes (`0x7408C9`).
pub const HANDLE_TABLE: u32 = 0x00CF_FE58;

/// The handle table of the crouched class (`0xCFFD68`, 29 words, read from the unpacked exe's `.data`): the class thunk
/// `0x741180` (vtable `0xBD30A0` slot `+0x50`) overwrites the argument the dispatcher pushed at `0x689D7E` with it
/// (`mov [esp+0xC], 0xCFFD68; jmp 0x73B550`).
pub const HANDLES_CROUCHED: [u32; 29] = [
    0x1E07_933A, 0x343E_06D0, 0x614B_2E07, 0x23A7_C407, 0xCDB6_B2CA, 0x3A97_30A0, 0x8509_01F6, 0xBBF6_AF9F, 0xBBF6_AF9F, 0x3C16_5288,
    0x5E7A_DCC3, 0xD491_DD44, 0xD491_DD44, 0x9B20_B655, 0x28FC_8AD9, 0xDF29_1074, 0xAEF9_664B, 0xB96D_6AF0, 0xB19E_ABC5, 0xB0B8_5FB4,
    0x8BDF_3D07, 0x9924_99F8, 0x69F3_3658, 0x4AB3_573D, 0x1D88_E276, 0x6207_B72F, 0xFB7A_8E1A, 0x8423_5D7E, 0x407B_6FA3,
];
/// The address of [`HANDLES_CROUCHED`], which the lookup cache key takes.
pub const HANDLE_TABLE_CROUCHED: u32 = 0x00CF_FD68;

/// The class of a `0x1610`-byte stance node. Both run the constructor `0x73A130`, Init `0x73B550` and Update `0x73CC40`; they
/// differ in the handle table Init is given and in the vtable's speed-band slot `+0x5C`: Upright's is `0x73D940`
/// ([`crate::soldier_update`]'s `speed_band`), the crouched class's is `0x63FEA0` = `xor eax, eax; ret 8` (bytes read at
/// `0x63FEA0`), which answers band 0 for every speed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SoldierClass {
    /// Vtable `0xBD2FE0`, table `0xCFFE58`.
    #[default]
    Upright,
    /// Vtable `0xBD30A0`, table `0xCFFD68`.
    Crouched,
}

impl SoldierClass {
    /// The handle table Init is given and its address.
    pub fn handles(self) -> (&'static [u32; 29], u32) {
        match self {
            SoldierClass::Upright => (&HANDLES, HANDLE_TABLE),
            SoldierClass::Crouched => (&HANDLES_CROUCHED, HANDLE_TABLE_CROUCHED),
        }
    }
}

/// The handle word each lookup-cache slot holds, in the order `0x7409B0` fills them (and so draws the game LCG): slot `i`
/// at record `+0xC + 0xC i` is the lookup of `handles[LOOKUP_ORDER[i]]`.
pub const LOOKUP_ORDER: [usize; 29] = [0, 1, 2, 3, 4, 5, 6, 27, 28, 7, 8, 9, 10, 11, 13, 12, 14, 15, 17, 16, 18, 19, 21, 20, 23, 24, 26, 25, 22];

/// Init's sampler bindings `0x744050` in call order (`0x73B669..0x73BACE`): the sampler's node offset and the cache slot
/// whose lookup it takes (the handle is that slot's, [`LOOKUP_ORDER`]). The reference bank `+0x3A4..` reuses bank A's
/// slots, and `+0x109C` reuses slot 10 (`[esp+0x10]` = record `+0x84`, `0x73B87B`).
pub const BINDINGS: [(u32, usize); 39] = [
    (0x3C, 0), (0x12C, 1), (0x8C, 2), (0x17C, 3), (0xDC, 4), (0x1CC, 5), (0x21C, 6), (0x26C, 7), (0x2BC, 8),
    (0x3A4, 0), (0x494, 1), (0x3F4, 2), (0x4E4, 3), (0x444, 4), (0x534, 5), (0x584, 6), (0x5D4, 7), (0x624, 8),
    (0x70C, 9), (0x75C, 10), (0x7AC, 11), (0x7FC, 12), (0x84C, 13), (0x8EC, 14), (0x89C, 15), (0x9CC, 16), (0xA1C, 17),
    (0xA6C, 18), (0xABC, 19), (0xB90, 20), (0xBE0, 21), (0xC30, 22), (0xC80, 23), (0xD54, 24), (0xDA4, 25), (0xDF4, 26),
    (0xE44, 27), (0x104C, 28), (0x109C, 10),
];

/// The weight tables of the MoveAim tracks: `+0x11A0` takes `0xD09420` (`0x73BC1C`), `+0x11A8` and `+0x11AC` take `0xD09600`
/// (`0x73BC34`, `0x73BC45`); the tables are [`crate::action_masks`]'.
pub use crate::action_masks::{MASK_D09420, MASK_D09600};

/// The records of the lookup cache (`0xF79528 + 0x168 k`, `k < 64`, linked by `0x740960`).
pub const CACHE_RECORDS: usize = 64;
/// The slots of the key-value set `0x17CF828` (`0x740D50`, probed `% 0x80`).
pub const KEY_SET_SLOTS: usize = 0x80;

/// One lookup-cache record (`0x168` bytes): its key (`+8`) and the 29 lookups `0x7409B0` filled it with, in
/// [`LOOKUP_ORDER`] (`+0xC + 0xC i`: clip, min, max).
#[derive(Clone, Debug, PartialEq)]
pub struct CacheRecord {
    pub key: u32,
    pub lookups: [ClipLookup; 29],
}

/// The soldier-class lookup cache behind `0x740880`: 64 records in most-recently-used order (head `0x1176264`, tail
/// `0x1176268`; `0x740D10` moves a hit to the head, `0x740CD0` takes the tail for a miss), found by key through the
/// open-addressed table `0x17CF408` / `0x17CF208`, and the set of key values `0x17CF828` the key's cells are checked
/// against. A key of 0 is never found (`0x8242B0` answers -1 for 0, `0x8242B9`) and never enters the table (`0x740F60`
/// writes 0 into an empty slot), so it misses every time.
#[derive(Clone, Debug, PartialEq)]
pub struct LookupCache {
    /// Record `k` is the one at `0xF79528 + 0x168 k`.
    pub records: Vec<CacheRecord>,
    /// Record indices from the head (most recently used) to the tail.
    pub order: Vec<usize>,
    /// The values `0x740D50` put in the key set, in insertion order (none zero or [`NONE_SENTINEL`]).
    pub key_values: Vec<u32>,
}

impl LookupCache {
    /// `0x740960`, run by the first `0x740C10` (flag `0x117619B`): the records linked in address order with key 0 (their
    /// lookups `.bss` zero), and the key set filled by `0x740D50` from `values`, the AnimationLookup's (`0xE00B080C`) cells
    /// 1–4 (`Gender`, `CharacterName`, `PrimaryEquipmentClass`, `PrimaryEquipmentName`) row by row: [`NONE_SENTINEL`] skipped
    /// (`0x740DC0`), a value already present not added again; 0 is inserted into an empty slot, which leaves it empty. The
    /// set's 128 slots full is an error: the insert's probe `0x740E00` then never ends.
    pub fn new(values: impl IntoIterator<Item = u32>) -> Result<LookupCache, String> {
        let mut key_values = Vec::new();
        for v in values {
            if v == NONE_SENTINEL || v == 0 || key_values.contains(&v) {
                continue;
            }
            if key_values.len() == KEY_SET_SLOTS {
                return Err(format!("0x740E00: the key set 0x17CF828 is full ({KEY_SET_SLOTS} values); inserting 0x{v:08X} never ends"));
            }
            key_values.push(v);
        }
        let zero = ClipLookup { clip: 0, min: 0.0, max: 0.0 };
        Ok(LookupCache {
            records: vec![CacheRecord { key: 0, lookups: [zero; 29] }; CACHE_RECORDS],
            order: (0..CACHE_RECORDS).collect(),
            key_values,
        })
    }

    /// [`Self::new`] from the shipped AnimationLookup: `0x740D50`'s walk of its rows' cells 1–4
    /// ([`mercs2_formats::anim_select::AnimSelector::lookup_key_cells`]).
    pub fn of_lookup(selector: &mercs2_formats::anim_select::AnimSelector) -> Result<LookupCache, String> {
        LookupCache::new(selector.lookup_key_cells())
    }

    /// The key set's 128 slots as `0x740D50` leaves them (`0x17CF828`): each value at the first empty slot from
    /// `value & 0x7F` on, in insertion order (`0x740DE7..0x740E10`); an empty slot holds 0.
    pub fn key_set_slots(&self) -> [u32; KEY_SET_SLOTS] {
        let mut slots = [0u32; KEY_SET_SLOTS];
        for &v in &self.key_values {
            let mut s = (v & 0x7F) as usize;
            while slots[s] != 0 {
                s = (s + 1) & 0x7F;
            }
            slots[s] = v;
        }
        slots
    }

    /// `0x740C10`'s rewrite (after the key builder `0x743B20`): each of the key's cells 1–4 that is not in the key set
    /// (`0x8242B0` on `0x17CF828`, 0 included) becomes [`NONE_SENTINEL`] (`0x740C54`, `0x740C77`, `0x740C9A`, `0x740CBF`).
    pub fn rewrite(&self, key: [u32; 7]) -> [u32; 7] {
        let mut k = key;
        for c in &mut k[1..5] {
            if *c == 0 || !self.key_values.contains(c) {
                *c = NONE_SENTINEL;
            }
        }
        k
    }

    /// `0x7408B3..0x7408CB`: the record key of a rewritten key for the handle table at `table`, cells 4 ^ 3 ^ 2 ^ 1 ^ the
    /// table's address.
    pub fn record_key(key: &[u32; 7], table: u32) -> u32 {
        key[4] ^ key[3] ^ key[2] ^ key[1] ^ table
    }

    /// `0x740880(guid, table)` past the key: the record holding `key`, moved to the head (`0x740D10`); else the tail
    /// record, its old key dropped from the table (`0x740FA0`), moved to the head, refilled by `fill` (`0x7409B0`) and
    /// entered under `key` (`0x740F60`). Returns the record's lookups.
    pub fn fetch<F>(&mut self, key: u32, fill: F) -> Result<[ClipLookup; 29], String>
    where
        F: FnOnce() -> Result<[ClipLookup; 29], String>,
    {
        let at = if key == 0 { None } else { self.order.iter().position(|&r| self.records[r].key == key) };
        let rec = match at {
            Some(i) => self.order.remove(i),
            None => {
                let r = self.order.pop().ok_or("the lookup cache holds no record")?;
                self.records[r] = CacheRecord { key, lookups: fill()? };
                r
            }
        };
        self.order.insert(0, rec);
        Ok(self.records[rec].lookups)
    }
}

/// A node the soldier pool hands out, with the pool wrapper (`0x30` bytes) that holds it: the wrapper's `+0x00` is the node,
/// its `+0x24 {next, prev, wrapper}` the list link. `wrapper` names the wrapper (its build order in [`SoldierPool::new`], the
/// capture's address in [`SoldierPool::with_lists`]).
#[derive(Clone, Debug, PartialEq)]
pub struct PooledNode {
    pub wrapper: u32,
    pub node: Box<LandMovement>,
}

/// The soldier node pool `[[0x1176114]+0x48]` (`0x38` bytes, built by `0x693A20` → `0x6968C0` = `[0x245E854]` = `0x34A0000`
/// in every capture read): a free list (sentinel `+0x00`, count `+0x0C`) and a used list (sentinel `+0x10`, count `+0x1C`) of
/// wrappers. Gated by `tests/soldier_pool_gates.rs` (gate A10: `0x68C070` and `0x248B8C0` run on the mid-mission capture's
/// pool).
#[derive(Clone, Debug, PartialEq)]
pub struct SoldierPool {
    /// Head to tail.
    free: std::collections::VecDeque<PooledNode>,
    /// Head to tail: each handed-out wrapper and its `+0x20` byte (set when [`Self::fetch`] built the node, clear for a
    /// warm-up node).
    used: Vec<(u32, bool)>,
    /// The name the next wrapper built takes.
    next_wrapper: u32,
}

impl SoldierPool {
    /// The nodes the pool is built with (`mov [esp+0x14], 0x1E` at `0x34A0049`).
    pub const WARM_UP: usize = 30;

    /// The pool's constructor `0x34A0000(pool)`: [`Self::WARM_UP`] times a wrapper (`0x84AC20(0x30)`) and a node
    /// (`0x84AC20(0x1610)`, the constructor `0x73A130` with the wrapper's `+0x10` as owner, `0x34A01E5`), the node's word
    /// `+0x08 |= 4` (no delete when its count drops to 0) and `+0x1600` = 1, the wrapper's `+0x20` = 0, the wrapper to the
    /// free list's tail (`0x34A020C..0x34A0230`). The owner address is passed as 0 (nothing the port runs reads it).
    pub fn new() -> Result<SoldierPool, String> {
        let mut free = std::collections::VecDeque::with_capacity(Self::WARM_UP);
        for wrapper in 0..Self::WARM_UP as u32 {
            let mut node = LandMovement::new(0)?;
            node.pooled = true;
            node.word_08 |= 4;
            free.push_back(PooledNode { wrapper, node: Box::new(node) });
        }
        Ok(SoldierPool { free, used: Vec::new(), next_wrapper: Self::WARM_UP as u32 })
    }

    /// A pool as a capture holds it: the free list head to tail and the used list head to tail with each wrapper's `+0x20`
    /// byte; wrappers built on demand later are named from `next_wrapper` on.
    pub fn with_lists(free: Vec<PooledNode>, used: Vec<(u32, bool)>, next_wrapper: u32) -> SoldierPool {
        SoldierPool { free: free.into(), used, next_wrapper }
    }

    /// The free list's wrappers, head to tail (`+0x0C` is their count).
    pub fn free_wrappers(&self) -> Vec<u32> {
        self.free.iter().map(|p| p.wrapper).collect()
    }

    /// The free list's nodes, head to tail.
    pub fn free_nodes(&self) -> impl Iterator<Item = &LandMovement> {
        self.free.iter().map(|p| &*p.node)
    }

    /// The used list's wrappers, head to tail (`+0x1C` is their count).
    pub fn used_wrappers(&self) -> Vec<u32> {
        self.used.iter().map(|u| u.0).collect()
    }

    /// `0x68BFB0` = `[0x245A0D8]` = `0x248B8C0` (every capture; edi = the pool): the free list's head, unlinked, as its last
    /// owner left it (no constructor, no Init: the caller's Init runs on that state); with the free list empty, a node built
    /// with `0x73A130`, `+0x1600` = 1, word `+0x08 |= 4`, its wrapper's `+0x20` = 1 (`0x248B8C0..0x248B9A0`). Either way the
    /// wrapper goes to the used list's tail.
    pub fn fetch(&mut self) -> Result<PooledNode, String> {
        let got = match self.free.pop_front() {
            Some(p) => {
                self.used.push((p.wrapper, false));
                p
            }
            None => {
                let mut node = LandMovement::new(0)?;
                node.pooled = true;
                node.word_08 |= 4;
                let wrapper = self.next_wrapper;
                self.next_wrapper = wrapper.wrapping_add(1);
                self.used.push((wrapper, true));
                PooledNode { wrapper, node: Box::new(node) }
            }
        };
        Ok(got)
    }

    /// `0x68C070(node)` (eax = the pool): the node's reference count (word `+0x08` bits 3–15) dropped to 0 — bit 2, set by
    /// every pool build, keeps it from being deleted (`0x68C07A..0x68C0C3`); the used list
    /// walked for its wrapper (`0x68C0CF..0x68C0EF`), the used count down one, the wrapper unlinked. A wrapper whose `+0x20`
    /// is set (built on demand) is destroyed with its node (vtable `+4` with 1, `0x84ACD0`; `0x68C0F6..0x68C137`); a warm-up
    /// one goes to the free list's tail, the node keeping every word (`0x68C14A..0x68C17A`).
    ///
    /// A node no used wrapper holds is an error: the walk ends with no wrapper and `0x68C0F1` reads `[0+0x20]`, an access
    /// violation in retail (retail-defect catalog #91).
    pub fn release(&mut self, mut p: PooledNode) -> Result<(), String> {
        p.node.word_08 &= 7;
        let i = self.used.iter().position(|u| u.0 == p.wrapper).ok_or_else(|| {
            format!("0x68C0F1: the soldier pool releases wrapper {} that its used list does not hold; the exe reads [0x20]", p.wrapper)
        })?;
        let (_, built_on_demand) = self.used.remove(i);
        if !built_on_demand {
            self.free.push_back(p);
        }
        Ok(())
    }
}

/// What Init `0x73B550` reads of the world.
#[derive(Clone, Debug)]
pub struct SoldierInit<'a> {
    /// The entity guid (`+0x2C`).
    pub guid: u32,
    /// The skeleton's bone table (the Init argument `[[0x649F00(guid)]]`, `0x689CC2`).
    pub bones: &'a BoneTable,
    /// The skeleton's bone count `[[skeleton+4]+0x10]` (the masks' length, `0x7381E3`).
    pub bone_count: usize,
    /// The skeleton's reference pose rotations (Hand Fixup's Init).
    pub reference_rotations: &'a [[f32; 4]],
    /// The handle table ([`HANDLES`] for this class) and its address ([`HANDLE_TABLE`]).
    pub handles: &'a [u32; 29],
    pub table: u32,
    /// The AnimationLookup key `0x743B20` builds for the entity (cells 0–6; cell 0 is the handle, written per lookup).
    pub key: [u32; 7],
    /// The guid is in the Players relation `0xDF9BE0` (`0x648D80`, `0x73B5FE`): `+0x15F1`.
    pub is_player: bool,
    /// The equipment class `0x73BBC3` reads: the `0x17BCDB8` record `+4` of the RuntimeInventory's (`0x17BF3D8`) primary
    /// item; [`EQUIPMENT_BARE`] without a record or item.
    pub primary_class: u32,
    /// `FUN_00665AF0` of the entity (only the orientation is read).
    pub transform: EntityTransform,
    /// The `_HumanPhysics` record (`0x17BC228`): words `+0x20`, `+0x24`, `+0x28`, `+0x2C`, `+0x40`, `+0x44`, `+0x54`.
    pub physics: [f32; 7],
    /// The HumanAnimationSystem record (`0x17BCCC8`) `+0x28`, `+0x2C`, `+0x30`.
    pub animation_system: [f32; 3],
}

/// The class `0x73BBF0` compares the primary equipment class with.
pub const CLASS_D48C7D34: u32 = 0xD48C_7D34;
/// `[0xDFC144]`: degrees to radians.
const DEG: f32 = f32::from_bits(0x3C8E_FA35);
/// `[0xB9B700]`: the aim tracks' fade rate.
const AIM_FADE_RATE: f32 = 5.0;
/// `[0xB977CC]`: the fidget delay's scale, seconds.
const FIDGET_SCALE: f32 = 15.0;
/// The first word of [`LandMovement::f`].
pub const FIELDS_BASE: u32 = 0x1564;
/// The node's float words `+0x1564..=+0x15E8`.
pub const FIELDS: usize = 34;

/// The track the node word `word` holds ([`track_fields`]): its blend index and slot.
fn track_at(word: u32) -> Result<(usize, usize), String> {
    let (_, blend, slot) = track_fields().into_iter().find(|f| f.0 == word).ok_or_else(|| format!("node word +0x{word:X} holds no track"))?;
    let b = BLENDS.iter().position(|s| s.offset == blend).expect("track_fields names BLENDS");
    Ok((b, slot))
}

/// The tracks Init resets faded out (flag 8 clear, rate 0, progress 1, eased 0), `0x73BC87..0x73BF7B`, then faded in
/// (flag 8 set, rate 0, progress 1, eased 1) `0x73BF80..0x73BFAD`, then out again (`+0x11B0`, `0x73BFB2`).
const RESET_OUT: [u32; 30] = [
    0x380, 0x384, 0x388, 0x6E8, 0x6EC, 0x6F0, 0x9B0, 0x9B4, 0x9B8, 0x9BC, 0x9C4, 0x9C8, 0xB80, 0xD44, 0xF08, 0x38C, 0x390, 0x394, 0x6F4,
    0x6F8, 0x6FC, 0xB88, 0xB8C, 0xD4C, 0xD50, 0xF10, 0xF14, 0x11A0, 0x11A8, 0x11AC,
];
const RESET_IN: [u32; 2] = [0x11A4, 0x11B4];
/// `0x73E420` (the moving mode's leave): these fade out at [`FADE_RATE`].
pub(crate) const LEAVE_MOVE: [u32; 17] = [0x380, 0x384, 0x388, 0x6E8, 0x6EC, 0x6F0, 0x9B0, 0x9B4, 0x9B8, 0x9BC, 0xB80, 0xD44, 0xF08, 0xB8C, 0xD50, 0xF14, 0x1198];
/// `0x73EFB0` (the stationary mode's enter): these fade in at [`FADE_RATE`].
pub(crate) const ENTER_IDLE: [u32; 10] = [0x398, 0x700, 0x9C0, 0xB84, 0xB88, 0xD48, 0xD4C, 0xF0C, 0xF10, 0x1198];

/// The soldier node.
#[derive(Clone, Debug, PartialEq)]
pub struct LandMovement {
    /// `+0x2C`: the entity guid (0 until Init).
    pub guid: u32,
    /// The samplers, in [`SAMPLERS`] order.
    pub samplers: Vec<Sampler>,
    /// The blends, in [`BLENDS`] order.
    pub blends: Vec<Blend>,
    /// `+0x1230`.
    pub hand_fixup: HandFixup,
    /// `+0x1464`.
    pub global_srt: GlobalSrt,
    /// `+0x14C4`.
    pub foot: FootPlacement,
    /// The vtable's class: the speed-band slot `+0x5C` and the handle table Init takes.
    pub class: SoldierClass,
    /// `+0x1600`: the soldier pool hands this node out (`0x248B98B` writes 1 after the constructor's 0); the controller build
    /// reads it at `0x689DFD`.
    pub pooled: bool,
    /// The word `+0x08`: bits 0–2 node flags (bit 2: a node whose count drops to 0 is not deleted, which every pool build
    /// sets), bits 3–15 the reference count ([`Self::refs`]). The constructor writes `0x000B` (`0x73A15F`).
    pub word_08: u16,
    /// `+0x30`: the locomotion mode (0 moving, 1 moving with the body turned against the move, 2 stationary; Init's 2).
    pub mode: i32,
    /// `+0x34`: the speed band of the moving modes (vtable `+0x5C` = `0x73D940`); neither the constructor nor Init writes it.
    pub band: i32,
    /// `+0x38`: the stationary mode's sub-state (0 idle; Init's, `0x73F13A`).
    pub idle_state: i32,
    /// `+0x1564..=+0x15E8`: the node's float words, by offset ([`Self::field`]). The ones Init writes are named in
    /// [`LandMovement::init`]; their meaning is read with Update `0x73CC40`.
    pub f: [f32; FIELDS],
    /// `+0x15EC..+0x15F3`: the node's bytes (`+0x15EC` aiming, `+0x15ED` aim state 2, `+0x15F1` the guid is a player,
    /// `+0x15F2` every sampler bound a clip).
    pub b: [u8; 8],
}

impl LandMovement {
    /// The constructor `0x73A130(node)` with `eax` = `owner` (the pool wrapper's `+0x10` address, which every sub-node and
    /// blend track keeps at `+0x24` / `+0x20`): the samplers in their constructed state with no guid; each blend allocated
    /// with its track count, every track added at weight 1.0 (`0x7385A0`) and fed by its [`BlendSpec::sources`] node, the
    /// [`BlendSpec::mode1`] tracks switched to mode 1 (`0x73B30F`, `0x73B3A8`); Hand Fixup, the root fixup (bone 0) and Foot
    /// Placement constructed; the Result fed by Foot Placement. The sub-nodes' bytes the constructor does not write keep
    /// what the allocator handed out (`0x84AC20` does not clear); the port holds them as zero (catalog #88).
    pub fn new(owner: u32) -> Result<LandMovement, String> {
        let mut blends = Vec::with_capacity(BLENDS.len());
        for spec in &BLENDS {
            let mut blend = Blend::new(spec.sources.len(), owner);
            for (i, &src) in spec.sources.iter().enumerate() {
                let slot = blend.add_track(1.0)?;
                if slot != i {
                    return Err(format!("blend {} took slot {slot} for its track {i}", spec.name));
                }
                let t = &mut blend.slots_mut()[slot];
                t.source = Some(src);
                if spec.mode1.contains(&i) {
                    t.flags = (t.flags & 0xF9) | 1;
                }
            }
            blends.push(blend);
        }
        Ok(LandMovement {
            guid: 0,
            samplers: vec![Sampler::new(); SAMPLERS.len()],
            blends,
            hand_fixup: HandFixup::constructed(),
            global_srt: GlobalSrt::new(0),
            foot: FootPlacement::constructed(),
            class: SoldierClass::Upright,
            pooled: false,
            word_08: 0x000B,
            mode: 0,
            band: 0,
            idle_state: 0,
            f: [0.0; FIELDS],
            b: [0; 8],
        })
    }

    /// The crouched class's node as the dispatcher builds it (`0x689D47..0x689D6F`): `0x84AC20(0x1610)` (not the pool: its
    /// word `+0x08` keeps the constructor's `0x000B`, so a count of 0 deletes it, and `+0x1600` stays the constructor's 0),
    /// the constructor `0x73A130`, then the vtable `0xBD30A0`.
    pub fn crouched(owner: u32) -> Result<LandMovement, String> {
        let mut node = LandMovement::new(owner)?;
        node.class = SoldierClass::Crouched;
        Ok(node)
    }

    /// The reference count, word `+0x08` bits 3–15.
    pub fn refs(&self) -> u16 {
        self.word_08 >> 3
    }

    /// One more reference: a port connected to the node (`0x7369E0` adds two and drops one, `0x7369E0..0x736A5B`).
    pub fn hold(&mut self) {
        self.word_08 = (self.word_08 & 0xFFF8).wrapping_add(8) | (self.word_08 & 7);
    }

    /// One reference less (`0x6895D0`, and `0x736950` when a port lets go): the count after. The exe's 16-bit count wraps from 0
    /// to `0x1FFF` and the node is then never released; that is an error here.
    pub fn drop_ref(&mut self) -> Result<u16, String> {
        if self.refs() == 0 {
            return Err(format!("0x6895D0: soldier node of 0x{:08X} drops a reference at count 0 (word +0x08 0x{:04X})", self.guid, self.word_08));
        }
        self.word_08 = ((self.word_08 & 0xFFF8) - 8) | (self.word_08 & 7);
        Ok(self.refs())
    }

    /// The float word at node offset `off` (`+0x1564..=+0x15E8`).
    pub fn field(&self, off: u32) -> f32 {
        self.f[((off - FIELDS_BASE) / 4) as usize]
    }

    pub(crate) fn set_field(&mut self, off: u32, v: f32) {
        self.f[((off - FIELDS_BASE) / 4) as usize] = v;
    }

    pub(crate) fn track(&mut self, word: u32) -> Result<&mut crate::graph::Track, String> {
        let (b, s) = track_at(word)?;
        Ok(&mut self.blends[b].slots_mut()[s])
    }

    /// The track the node word `word` holds ([`track_fields`]).
    pub fn track_of(&self, word: u32) -> Result<&crate::graph::Track, String> {
        let (b, s) = track_at(word)?;
        Ok(&self.blends[b].slots()[s])
    }

    /// `0x73C760`: the fidget delays. Two steps of the game LCG give a float in `[1, 2)` (`0x538E2F` loads the state,
    /// `0x73C766..0x73C798`); `+0x1590` = `((f - 1.0) + 1.0) * 15.0`, `+0x1594` = 3.0.
    pub(crate) fn fidget_delays(&mut self, rng: &mut Lcg) {
        let u = rng.next_unit();
        self.set_field(0x1590, (u + 1.0) * FIDGET_SCALE);
        self.set_field(0x1594, 3.0);
    }

    /// Init `0x73B550(guid, skeleton, table)` on a node as the pool handed it out: a fresh one, or one that still holds its
    /// last owner's state (Init leaves every word it does not write as it was). In the exe's order:
    ///
    /// 1. the flags clear (`+0x1C &= 0x87`, graph plumbing the port does not hold), the word `+0x08` = its bits 0–2 and a
    ///    count of 1 (`0x73B567..0x73B57A`); `+0x158C` = 1.0, `+0x15C8` =
    ///    100.0, `+0x1564`, `+0x1588`, `+0x1590`, `+0x15C4`, `+0x15CC..+0x15D8` = 0; bytes `+0x15EC`, `+0x15ED`, `+0x15EF`,
    ///    `+0x15F0` = 0; the guid; `+0x15F1` = `is_player`;
    /// 2. the lookups: [`LookupCache::fetch`] under the rewritten key's [`LookupCache::record_key`], a miss filled by
    ///    `query` (the AnimationLookup row a handle's query keeps under the rewritten key, `0x743CD0` past its key) in
    ///    [`LOOKUP_ORDER`], drawing from `rng` ([`crate::graph::row_lookup`]);
    /// 3. the 39 [`BINDINGS`] (`0x744050`); `+0x15F2` = every one bound a clip other than the "no clip" one;
    /// 4. the masks of MoveAim's tracks 0, 2, 3 ([`MASK_D09420`], [`MASK_D09600`]); Hand Fixup's Init with the byte 0 when
    ///    the class is bare or [`CLASS_D48C7D34`], else `0x24`; the root fixup's and Foot Placement's Inits;
    /// 5. the track resets, the mode stationary (`+0x30` = 2, `+0x38` = 0), `+0x1568` and `+0x1574` the orientation's
    ///    axis, `+0x1580` = 0, `+0x1584` and `+0x15E8` its heading (`0x823BC0`); `+0x15A4` = physics `+0x54` in radians,
    ///    `+0x15A8` = 0, the thresholds `+0x15AC..+0x15B8` (vtable `+0x54` = `0x73CBB0`); `+0x1598` / `+0x159C` the
    ///    HumanAnimationSystem record's `+0x28` / `+0x2C` in radians, `+0x15A0` its `+0x30`;
    /// 6. the moving mode's leave `0x73E420`, the aim's leave `0x740800`, `0x740560` (RTHuman `+0x3C` loses bit 0x20 through
    ///    `rt_flags`, `+0x158C` = 1.0), MoveAim track 3 and PostIK track 0 fade out (`0x73C1BC..0x73C213`), the stationary
    ///    mode's enter `0x73EFB0` (with no target, `edi` = 0: its fades, the fidget delays of `0x73C760` drawing twice from
    ///    `rng`, `+0x38` = 0, `+0x15A8` = 0, `+0x15BC` = `+0x15C0` = the heading; vtable `+0x58` is `0x848E30`, `ret 4`);
    /// 7. `+0x15DC` = 2.0, `+0x15E0` = 0.0 for [`CLASS_D48C7D34`] else 1.0, `+0x15E4` = 0.5.
    pub fn init<Q, F>(&mut self, input: &SoldierInit, cache: &mut LookupCache, mut query: Q, mut find: F, rng: &mut Lcg, rt_flags: &mut u16) -> Result<(), String>
    where
        Q: FnMut(u32, &[u32; 7]) -> Option<LookupRow>,
        F: FnMut(u32) -> Option<AnimAsset>,
    {
        self.word_08 = (self.word_08 & 7) | 8;
        for (off, v) in [(0x158C, 1.0), (0x1564, 0.0), (0x1588, 0.0), (0x1590, 0.0), (0x15C4, 0.0), (0x15C8, 100.0)] {
            self.set_field(off, v);
        }
        for off in [0x15CC, 0x15D0, 0x15D4, 0x15D8] {
            self.set_field(off, 0.0);
        }
        for i in [0usize, 1, 3, 4] {
            self.b[i] = 0;
        }
        self.guid = input.guid;
        self.b[5] = u8::from(input.is_player);

        let key = cache.rewrite(input.key);
        let record = LookupCache::record_key(&key, input.table);
        let lookups = cache.fetch(record, || {
            let mut out = [ClipLookup::NONE; 29];
            for (slot, &word) in LOOKUP_ORDER.iter().enumerate() {
                let handle = input.handles[word];
                out[slot] = crate::graph::row_lookup(query(handle, &key).as_ref(), rng)?;
            }
            Ok(out)
        })?;

        let mut bound = true;
        for (sampler, slot) in BINDINGS {
            let i = SAMPLERS.iter().position(|&s| s == sampler).expect("BINDINGS names SAMPLERS");
            let handle = input.handles[LOOKUP_ORDER[slot]];
            bound &= self.samplers[i].bind(input.guid, handle, &lookups[slot], &mut find);
        }
        self.b[6] = u8::from(bound);

        let d48c = input.primary_class == CLASS_D48C7D34;
        let byte = if input.primary_class == EQUIPMENT_BARE || d48c { 0 } else { 0x24 };
        self.track(0x11A0)?.set_bone_mask(input.bone_count, &MASK_D09420, input.bones)?;
        self.track(0x11A8)?.set_bone_mask(input.bone_count, &MASK_D09600, input.bones)?;
        self.track(0x11AC)?.set_bone_mask(input.bone_count, &MASK_D09600, input.bones)?;
        self.hand_fixup.init(byte, input.bones, input.reference_rotations)?;
        self.global_srt.init(input.bones);
        self.foot.init(input.bones, input.guid);

        for w in RESET_OUT {
            let t = self.track(w)?;
            t.flags &= !TRACK_FADING_IN;
            t.rate = 0.0;
            t.progress = 1.0;
            t.eased = 0.0;
        }
        for w in RESET_IN {
            let t = self.track(w)?;
            t.flags |= TRACK_FADING_IN;
            t.rate = 0.0;
            t.progress = 1.0;
            t.eased = 1.0;
        }
        {
            let t = self.track(0x11B0)?;
            t.flags &= !TRACK_FADING_IN;
            t.rate = 0.0;
            t.progress = 1.0;
            t.eased = 0.0;
        }

        let q = input.transform.orientation;
        let axis = crate::civ::orientation_axis(q);
        self.mode = 2;
        self.idle_state = 0;
        for (k, v) in axis.into_iter().enumerate() {
            self.set_field(0x1568 + 4 * k as u32, v);
            self.set_field(0x1574 + 4 * k as u32, v);
        }
        let heading = crate::civ::orientation_heading(q);
        self.set_field(0x1584, heading);
        self.set_field(0x15E8, heading);
        self.set_field(0x1580, 0.0);
        let [p20, p24, p28, p2c, p40, p44, p54] = input.physics;
        self.set_field(0x15A4, p54 * DEG);
        self.set_field(0x15A8, 0.0);
        // vtable +0x54 = 0x73CBB0
        self.set_field(0x15B8, (p44 + p40) * 0.5);
        self.set_field(0x15AC, (p20 + p24) * 0.5);
        self.set_field(0x15B0, (p24 + p28) * 0.5);
        self.set_field(0x15B4, if p2c > p28 { (p28 + p2c) * 0.5 } else { f32::MAX });
        let [a28, a2c, a30] = input.animation_system;
        self.set_field(0x1598, a28 * DEG);
        self.set_field(0x159C, a2c * DEG);
        self.set_field(0x15A0, a30);

        self.leave_move()?;
        self.aim_off()?;
        self.aim_leave_state2(rt_flags)?;
        // 0x73C1BC..0x73C213
        self.track(0x11AC)?.start_fade_out(AIM_FADE_RATE);
        self.track(0x11B0)?.start_fade_out(AIM_FADE_RATE);
        // 0x73EFB0 with edi = 0
        self.enter_idle(None, rng)?;

        self.set_field(0x15DC, 2.0);
        self.set_field(0x15E0, if d48c { 0.0 } else { 1.0 });
        self.set_field(0x15E4, 0.5);
        Ok(())
    }

    /// The blend at node offset `offset`.
    pub fn blend(&self, offset: u32) -> Option<&Blend> {
        BLENDS.iter().position(|b| b.offset == offset).map(|i| &self.blends[i])
    }

    /// `0x73C270` (the node's destructor, vtable `0xBD2FE0`): every sampler gives back its hold on its clip asset
    /// ([`Sampler::destruct`], `0x745800`), last constructed first (`0x109C, 0x104C, 0xE44 ... 0x8C, 0x3C`: [`SAMPLERS`]
    /// reversed). The rest of the teardown (the embedded nodes' links `0x736950`, the blends' track arrays `0x407a20`,
    /// Foot Placement `0x744F40`, Hand Fixup `0x748B90`, `0x7460A0`) is the memory the node's Rust fields free. The node's
    /// word `+0x08` loses its low two bits (`and word [edi+8], 0xFFFC`, `0x73C73D`), the vtable goes back to the
    /// node base `0xBD2CCC`.
    pub fn destruct<R: FnMut(u32, usize)>(&mut self, mut release: R) {
        for sampler in self.samplers.iter_mut().rev() {
            sampler.destruct(&mut release);
        }
        self.word_08 &= 0xFFFC;
    }

    /// The sampler at node offset `offset`.
    pub fn sampler(&self, offset: u32) -> Option<&Sampler> {
        SAMPLERS.iter().position(|&s| s == offset).map(|i| &self.samplers[i])
    }

    /// The node's Evaluate: the Result `0x73A0E0` pulls its input (Foot Placement) and so on down the graph ([`Pull`]).
    /// `reference` is the skeleton the samplers and Hand Fixup read, `parents` its parent indices, and `sample_tracks(i, t)`
    /// is Havok `sampleTracks` of sampler `i`'s clip at time `t`.
    ///
    /// A block of the exe's graph this port does not run, reached by the pull, is [`SoldierEvalError::Unported`] with its
    /// entry address; every other failure is [`SoldierEvalError::Fatal`].
    pub fn evaluate<F>(&mut self, reference: &SamplerReference, parents: &[i16], sample_tracks: F) -> Result<SoldierPose, SoldierEvalError>
    where
        F: FnMut(usize, f32) -> Result<Vec<BonePose>, String>,
    {
        let LandMovement { blends, samplers, hand_fixup, global_srt, foot, .. } = self;
        let mut pull = Pull {
            blends: &blends[..],
            samplers: &mut samplers[..],
            hand_fixup,
            global_srt,
            foot,
            reference,
            parents,
            sample_tracks,
            memo: std::collections::HashMap::new(),
            pulled: Vec::new(),
            failure: None,
        };
        let pose = pull.pull(RESULT.0)?;
        Ok(SoldierPose { pose, pulled: pull.pulled })
    }
}

/// The output of [`LandMovement::evaluate`]: the Result's pose, and the nodes the pull evaluated in pull order (each once).
#[derive(Clone, Debug)]
pub struct SoldierPose {
    pub pose: PoseRef,
    pub pulled: Vec<u32>,
}

/// Why a soldier Evaluate produced no pose.
#[derive(Clone, Debug, PartialEq)]
pub enum SoldierEvalError {
    /// The exe runs a block this port does not: its entry address (a Hand Fixup block `0x746206`,
    /// `0x74652D`, `0x7469B1`, `0x746D9F`, `0x747192`, the Foot Placement leg solver's call site `0x7445B5`).
    Unported(u32),
    /// A port error (a clip with no decoded animation, a shape mismatch): not a path the exe takes, so the caller fails.
    Fatal(String),
}

/// `0x746110`'s block for a flag byte, the first block whose bit is set in the order `0x746110` tests them (`0x7461F9`
/// `0x40`, then `0x01`, `0x02`, `0x08`, `0x10`; each block's entry). `None` for a byte the bare path and `0x04` / `0x24` run.
pub fn hand_fixup_block(flags: u8) -> Option<u32> {
    [(0x40, 0x0074_6206), (0x01, 0x0074_652D), (0x02, 0x0074_69B1), (0x08, 0x0074_6D9F), (0x10, 0x0074_7192)]
        .into_iter()
        .find(|&(bit, _)| flags & bit != 0)
        .map(|(_, addr)| addr)
}

/// The memoised pull over one soldier node's graph. A node is evaluated the first time a consumer pulls it and its pose is
/// shared with every later consumer (the exe's flag `0x08` and the `0x736880` copy; value-equal, see `map_soldier_eval.md`).
struct Pull<'a, F> {
    blends: &'a [Blend],
    samplers: &'a mut [Sampler],
    hand_fixup: &'a mut HandFixup,
    global_srt: &'a mut GlobalSrt,
    foot: &'a mut FootPlacement,
    reference: &'a SamplerReference<'a>,
    parents: &'a [i16],
    sample_tracks: F,
    memo: std::collections::HashMap<u32, PoseRef>,
    pulled: Vec<u32>,
    /// The typed failure of the pull a blend's closure ran into (the blend's own error is a string).
    failure: Option<SoldierEvalError>,
}

impl<F> Pull<'_, F>
where
    F: FnMut(usize, f32) -> Result<Vec<BonePose>, String>,
{
    fn pull(&mut self, node: u32) -> Result<PoseRef, SoldierEvalError> {
        if let Some(p) = self.memo.get(&node) {
            return Ok(Rc::clone(p));
        }
        let out = self.compute(node)?;
        self.pulled.push(node);
        self.memo.insert(node, Rc::clone(&out));
        Ok(out)
    }

    /// One node's Evaluate, by its offset.
    fn compute(&mut self, node: u32) -> Result<PoseRef, SoldierEvalError> {
        let fatal = SoldierEvalError::Fatal;
        if let Some(i) = SAMPLERS.iter().position(|&s| s == node) {
            let reference = self.reference;
            let tracks = &mut self.sample_tracks;
            return self.samplers[i].evaluate(reference, |t| tracks(i, t)).map_err(fatal);
        }
        if let Some(b) = BLENDS.iter().position(|s| s.offset == node) {
            let blends = self.blends;
            let reference = self.reference;
            let result = blends[b].evaluate(reference.pose, |src| match self.pull(src) {
                Ok(p) => Ok(p),
                Err(e) => {
                    let msg = format!("{e:?}");
                    self.failure = Some(e);
                    Err(msg)
                }
            });
            return match result {
                Ok(p) => Ok(p),
                Err(msg) => Err(self.failure.take().unwrap_or(SoldierEvalError::Fatal(msg))),
            };
        }
        if let Some(&(_, [p0, p1])) = SUBTRACTS.iter().find(|s| s.0 == node) {
            let a = self.pull(p0)?;
            let b = self.pull(p1)?;
            return Subtract.evaluate(&a, &b).map_err(fatal);
        }
        if node == HAND_FIXUP.0 {
            let a = self.pull(HAND_FIXUP.1[0])?;
            let b = self.pull(self.hand_fixup.in1)?;
            if let Some(addr) = hand_fixup_block(self.hand_fixup.b_e0) {
                return Err(SoldierEvalError::Unported(addr));
            }
            let parents = self.parents;
            return self.hand_fixup.evaluate(parents, &a, &b).map_err(fatal);
        }
        if node == GLOBAL_SRT.0 {
            let input = self.pull(GLOBAL_SRT.1)?;
            return self.global_srt.apply(&input).map_err(fatal);
        }
        if node == FOOT.0 {
            let input = self.pull(GLOBAL_SRT.0)?;
            if self.foot.leg_solver_enabled() {
                return Err(SoldierEvalError::Unported(0x0074_45B5));
            }
            return self.foot.evaluate(&input, || Ok(Rc::clone(&input))).map_err(fatal);
        }
        if node == RESULT.0 {
            return self.pull(FOOT.0);
        }
        Err(SoldierEvalError::Fatal(format!("soldier graph: node 0x{node:X} is not a node of the graph")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The class tables are the words read from the exe's `.data` (`STANCE_LOCOMOTION_TABLES`), and the crouched node is the
    /// constructor's node with the crouched class and no pool flag.
    #[test]
    fn the_classes_hold_the_exes_tables() {
        use mercs2_formats::anim_select::STANCE_LOCOMOTION_TABLES;
        for (class, stance) in [(SoldierClass::Upright, 0x12C0_7B18), (SoldierClass::Crouched, 0xC888_6020)] {
            let (handles, table) = class.handles();
            let (_, address, words) = STANCE_LOCOMOTION_TABLES.iter().find(|t| t.0 == stance).unwrap();
            assert_eq!((table, &handles[..]), (*address, &words[..29]));
        }
        let n = LandMovement::crouched(0).unwrap();
        assert!(!n.pooled && n.word_08 == 0x000B && n.class == SoldierClass::Crouched);
    }

    #[test]
    fn every_track_field_names_a_slot_of_its_blend() {
        let n = LandMovement::new(0).unwrap();
        for (word, blend, slot) in track_fields() {
            let b = n.blend(blend).unwrap();
            assert!(slot < b.slots().len(), "+0x{word:X}");
            assert_eq!(b.active()[slot], slot);
        }
        assert_eq!(track_fields().len(), 50);
        assert_eq!(track_fields().iter().find(|f| f.0 == 0x11A8), Some(&(0x11A8, 0x11B8, 2)));
    }

    #[test]
    fn every_source_is_a_node_of_the_graph() {
        let nodes: Vec<u32> = SAMPLERS
            .iter()
            .copied()
            .chain(BLENDS.iter().map(|b| b.offset))
            .chain(SUBTRACTS.iter().map(|s| s.0))
            .chain([HAND_FIXUP.0, GLOBAL_SRT.0, FOOT.0])
            .collect();
        for b in &BLENDS {
            for s in b.sources {
                assert!(nodes.contains(s), "{} source 0x{s:X}", b.name);
            }
        }
        for s in SUBTRACTS.iter().flat_map(|s| s.1).chain(HAND_FIXUP.1).chain([GLOBAL_SRT.1, RESULT.1]).chain(FOOT.1) {
            assert!(nodes.contains(&s), "0x{s:X}");
        }
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// The exe's `0x73C760` vectors (`tests/fn_vectors/0073c760.yaml`, run with `mercs2_probe fn-vectors`).
    const VECTORS_FIDGET: &str = include_str!("../tests/fn_vectors/0073c760.vec");
    /// The exe the vectors were run on (the header's `image_sha256`).
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(b[off..off + 4].try_into().expect("4 bytes"))
    }

    /// `0x73C760` (`fidget_delays`): the LCG state at `0xDFCBAC` is the seed the spec feeds (`inputs[1]`). Per row, the
    /// port draws from a [`Lcg`] with that state and writes the node's `+0x1590` and `+0x1594`; the exe's `this` after the
    /// call holds the same two words, and the exe's state after the call equals the port's state. The port writes no other
    /// field, so the rest of the node is not compared.
    #[test]
    fn fn_0073c760_fidget_delays() {
        let v = Vectors::parse(VECTORS_FIDGET).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some("0x0073c760"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let mut rng = Lcg { state: word_at(&c.inputs[1], 0) };
            let mut node = LandMovement::new(0).expect("a stance node");
            node.fidget_delays(&mut rng);
            let this_after = &c.outputs[0];
            assert_eq!(node.field(0x1590).to_bits(), word_at(this_after, 0x1590), "case {} +0x1590", c.index);
            assert_eq!(node.field(0x1594).to_bits(), word_at(this_after, 0x1594), "case {} +0x1594", c.index);
            assert_eq!(rng.state, word_at(&c.outputs[1], 0), "case {} LCG state", c.index);
        }
    }
}
