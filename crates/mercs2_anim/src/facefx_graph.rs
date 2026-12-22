//! The words the exe's FaceFX face graph changes while an actor plays: what its nodes and master bones hold beside the
//! parsed archive ([`mercs2_formats::facefx::Actor`]). [`crate::facefx::FaceRig`] evaluates the graph on them and
//! [`crate::facefx::FxPlayer::update_graph`] sets them each frame.
//!
//! The exe keeps these words in the actor's own node and bone objects, so every player of one actor shares them; a
//! [`FaceGraphState`] is that sharing when one is passed to every player of its actor.

use crate::facefx::UNSET_TIME_F32;
use mercs2_formats::facefx::{Actor, NodeKind};

pub use crate::facefx::{new_anim_group, FxAnimObject, DEFAULT_F20, DEFAULT_F24};

/// `1.0` (`[0xB9B664]`): what the face bone's constructor gives both weights.
const ONE: f32 = 1.0;

/// The words of a face-graph node (`0x50` bytes; `0x54` for a delta node) that its evaluation reads and writes. The
/// node constructor (`0x729A50`, hop to `0x501EB6` and `0x729A56`) gives `+0x0C`, `+0x10` and `+0x1C` the unset value
/// [`UNSET_TIME_F32`]; the delta node's factory (`0x731170`) gives `+0x50` the same.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeWords {
    /// `+0x0C`: the node's value this frame, unset until evaluated (`0x729B8E` reads it, `0x729D68` / `0x729DA7` write it).
    pub value: f32,
    /// `+0x10`: the value an anim curve wrote (`0x72AF60`), or the clock for a current-time node (the third block of
    /// `0x728EC0`, `0x729124`); read at `0x729CA3` / `0x729D01`.
    pub track: f32,
    /// `+0x1C`: the user value (read at `0x729CB8` / `0x729D14`), unset at the start of every update (`0x728F05`).
    pub user: f32,
    /// `+0x20`: how [`NodeWords::user`] joins the value (read at `0x729CC6` / `0x729D30` / `0x729D48`): 0 added, 1
    /// multiplied, 2 replaces it. The constructor does not write it; it is read only while the user value is set.
    pub user_op: i32,
    /// `+0x50` of a delta node: what its input gave the last time it was evaluated (read at `0x731264`, written at
    /// `0x731298`). No update resets it.
    pub previous: f32,
}

impl NodeWords {
    /// The words of a new node.
    pub fn new() -> NodeWords {
        NodeWords { value: UNSET_TIME_F32, track: UNSET_TIME_F32, user: UNSET_TIME_F32, user_op: 0, previous: UNSET_TIME_F32 }
    }
}

impl Default for NodeWords {
    fn default() -> NodeWords {
        NodeWords::new()
    }
}

/// The two weights of a master bone (the actor's `0x58`-byte records at `actor+0x10`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoneWeight {
    /// `+0x44`: the archive's weight ([`mercs2_formats::facefx::MasterBone::weight`]), `1.0` when the list stores none
    /// (`0x72F105`-`0x72F125` set both weights to `[0xB9B664]` before the archive's is read).
    pub weight: f32,
    /// `+0x48`: [`BoneWeight::weight`], or the playing anim's weight for the bone (`0x728FAB`, `0x7290CB`).
    pub current: f32,
}

/// An actor's graph and master bones as they stand between two updates.
#[derive(Debug, Clone, PartialEq)]
pub struct FaceGraphState {
    /// The nodes, in the order of [`Actor::nodes`] (the array at `actor+0x2C`, count `actor+0x34`).
    pub nodes: Vec<NodeWords>,
    /// The master bones, in the order of [`Actor::master_bones`].
    pub bones: Vec<BoneWeight>,
    /// The current-time nodes: the class group `actor+0x44` picks in the table at `actor+0x38` (`0x72D400` sets the
    /// index to the group of `FxCurrentTimeNode`, -1 when the graph has no such node).
    pub time_nodes: Vec<usize>,
}

impl FaceGraphState {
    /// The words of `actor` as its load leaves them.
    pub fn new(actor: &Actor) -> FaceGraphState {
        FaceGraphState {
            nodes: vec![NodeWords::new(); actor.nodes.len()],
            bones: actor
                .master_bones
                .iter()
                .map(|m| BoneWeight { weight: m.weight.unwrap_or(ONE), current: ONE })
                .collect(),
            time_nodes: actor
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| matches!(n.kind, NodeKind::CurrentTime))
                .map(|(i, _)| i)
                .collect(),
        }
    }

    /// The first block of `0x728EC0` (`0x728EE0`-`0x728F7A`): the value, track and user words of every node become
    /// unset. `+0x20` and `+0x50` stay.
    pub fn reset_nodes(&mut self) {
        for n in &mut self.nodes {
            n.value = UNSET_TIME_F32;
            n.track = UNSET_TIME_F32;
            n.user = UNSET_TIME_F32;
        }
    }

    /// The second block of `0x728EC0` (`0x728F80`-`0x7290E4`): every bone's current weight becomes its own, then each of
    /// `weights` (the playing anim's, `anim+0x28`, count `anim+0x30`), in order, is stored in the first bone of its name.
    /// A name no bone of `actor` has is passed over. `actor` is the actor this state was made from. The exe copies the
    /// weights through the x87 stack, which quiets a signalling NaN; the copy here keeps the bits.
    pub fn set_bone_weights(&mut self, actor: &Actor, weights: &[(String, f32)]) {
        for b in &mut self.bones {
            b.current = b.weight;
        }
        for (name, w) in weights {
            if let Some((b, _)) = self.bones.iter_mut().zip(&actor.master_bones).find(|(_, m)| m.bone.name == *name) {
                b.current = *w;
            }
        }
    }

    /// The third block of `0x728EC0` (`0x7290EA`-`0x72919C`): the clock, rounded to f32, is every current-time node's
    /// track value.
    pub fn set_time(&mut self, clock: f64) {
        for &i in &self.time_nodes {
            if let Some(n) = self.nodes.get_mut(i) {
                n.track = clock as f32;
            }
        }
    }
}
