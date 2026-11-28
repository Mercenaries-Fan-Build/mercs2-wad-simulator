//! The Foot Placement node (`0xBD3420`, `0x70` bytes of fields up to its Havok solver objects): the constructor
//! `0x744B70`, Init `0x744C20` and the per-frame Update `0x744FD0` (`blend_graph.md` §1.4 of the NPC-actors notes,
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/blend_graph.md>).
//!
//! This module is the node's own state; which entities get the placement bit is [`crate::foot_select`]. The
//! arithmetic is the exe's scalar `f32` SSE, gated through the civilian node (`tests/civ_gates.rs`, `tests/civ_init_gates.rs`).

use crate::graph::BoneTable;

/// `[0xDFDCA4]`: the lower clamp of the smoothed pelvis offset.
const OFFSET_MIN: f32 = -0.5;
/// `[0xBBB99C]`: the upper clamp.
const OFFSET_MAX: f32 = 0.5;
/// `[0xB97744]`: the smoothing gain applied to the target offset each second.
const OFFSET_GAIN: f32 = 4.0;

/// The bone hashes of the two leg chains `0x744C20` resolves, three per leg (`0x744DC2`, `0x744DE5`, `0x744E0D`, `0x744E7C`,
/// `0x744E9F`, `0x744EC7`). The names are not cracked.
pub const LEG_BONE_HASHES: [[u32; 3]; 2] = [[0x7685_3D12, 0xA76C_9842, 0x1226_F58D], [0xC229_9AC4, 0x0163_705C, 0x3120_671B]];

/// What `FUN_00665AF0` returns for the node's entity key: position, frame stamp and orientation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityTransform {
    pub position: [f32; 3],
    pub stamp: u32,
    /// x y z w.
    pub orientation: [f32; 4],
}

/// The fields `0x744FD0` reads and writes.
#[derive(Clone, Debug, PartialEq)]
pub struct FootPlacement {
    /// `+0x38`: the entity key the node was constructed with.
    pub entity: u32,
    /// `+0x3C`: the smoothed pelvis offset.
    pub offset: f32,
    /// `+0x40`: the target offset the evaluation writes.
    pub target: f32,
    /// `+0x44`: the entity position at the last update.
    pub position: [f32; 3],
    /// `+0x50`: the frame stamp, kept one past the largest stamp seen.
    pub stamp: u32,
    /// `+0x54`: the entity orientation at the last update.
    pub orientation: [f32; 4],
    /// `+0x64`: the evaluation has run since the node was last disabled.
    pub started: bool,
    /// `+0x65`: the entity holds the foot-placement bit this frame.
    pub enabled: bool,
    /// The bone indices (low words of the table values) the two leg solvers are set up from, in
    /// [`LEG_BONE_HASHES`] order (`0x744DE1`, `0x744E09`, `0x744E34`, ...).
    pub leg_bones: [[u16; 3]; 2],
}

impl FootPlacement {
    /// `0x744B70` on zeroed node memory: the stamp counter takes `add [eax+0x50], 1`, the orientation is the identity.
    pub fn constructed() -> FootPlacement {
        FootPlacement {
            entity: 0,
            offset: 0.0,
            target: 0.0,
            position: [0.0; 3],
            stamp: 1,
            orientation: [0.0, 0.0, 0.0, 1.0],
            started: false,
            enabled: false,
            leg_bones: [[0; 3]; 2],
        }
    }

    /// `0x744C20(skeleton, entity)`: the entity key, offsets 0, the position and orientation reset (the stamp counter takes
    /// another `add [edi+0x50], 1`), the node disabled, and the leg bone indices looked up in the skeleton's bone table.
    pub fn init(&mut self, bones: &BoneTable, entity: u32) {
        self.entity = entity;
        self.offset = 0.0;
        self.target = 0.0;
        self.stamp = self.stamp.wrapping_add(1);
        self.orientation = [0.0, 0.0, 0.0, 1.0];
        self.position = [0.0; 3];
        self.started = false;
        self.enabled = false;
        for (leg, hashes) in self.leg_bones.iter_mut().zip(LEG_BONE_HASHES) {
            for (bone, hash) in leg.iter_mut().zip(hashes) {
                *bone = bones.lookup(hash) as u16;
            }
        }
    }

    /// `0x744FD0`: advance the smoothed offset toward the target (`offset += target * dt * 4`, clamped to
    /// `[-0.5, 0.5]`), take the enabled byte from the selection (`record exists and its flags byte has bit 2`,
    /// `0x74506A`), store the entity's position and orientation and move the stamp to one past the larger of
    /// the old and the new.
    pub fn update(&mut self, dt: f32, selected: bool, entity: &EntityTransform) {
        let mut v = self.target * dt * OFFSET_GAIN + self.offset;
        if OFFSET_MIN > v {
            v = OFFSET_MIN;
        } else if v > OFFSET_MAX {
            v = OFFSET_MAX;
        }
        self.offset = v;
        self.enabled = selected;
        self.position = entity.position;
        self.orientation = entity.orientation;
        self.stamp = if self.stamp > entity.stamp { self.stamp + 1 } else { entity.stamp + 1 };
    }
}
