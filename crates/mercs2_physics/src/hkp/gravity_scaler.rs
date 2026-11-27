//! The game's gravity scaler action (pc-v10 vtable `0xBA91C4`, 0x2C bytes, an `hkpUnaryAction`): one
//! linear impulse a step that makes its body fall under `scale` times the world's gravity.
//!
//! The common owner setup `0x431760` gives one to every link of an entity that has a
//! `PhysicsPropertyGravityScaler` row (`0x4318C4`–`0x431A37`): a link whose list already holds an
//! action with `userData & 4`, or without a body, or whose body's motion type is 7 or 6, gets none;
//! the action's `userData` is 4. Source: the notes repo's
//! [`havok_contact/n10/buoyancy_action_spec.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md)
//! §19, with the listing `n10/disasm/d_42eeb0_action_ba91c4.s`.

use super::buoyancy::ActionBody;
use super::motion::{MOTION_FIXED, MOTION_KEYFRAMED};
use super::StepInfo;

/// The action's vtable.
pub const VTABLE: u32 = 0x00BA_91C4;
/// The action's `userData` (`+0x10`): the mark the attach loop tests so that a link gets one.
pub const USER_DATA: u32 = 4;
/// `f32 [0xDFDDCC]` and `[0xB9C174]`: the bounds the constructor holds the scale to.
const LOWEST: f32 = -10.0;
const HIGHEST: f32 = 10.0;

/// Whether the attach loop gives a link whose body has `motion_type` the action: not a fixed or a
/// keyframed one (types 7 and 6 are skipped, as applyAction skips them at `0x42EF50`–`0x42EF5A`).
pub fn attaches_to(motion_type: u8) -> bool {
    motion_type != MOTION_FIXED && motion_type != MOTION_KEYFRAMED
}

/// The gravity scaler's one field of its own (`+0x28`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GravityScalerAction {
    pub scale: f32,
}

impl GravityScalerAction {
    /// The constructor `0x42EEC0(body, scale)` on a body: the scale, held to −10..10 by two `comiss`
    /// (−10 when −10 > scale, 10 when scale > 10; a NaN stays).
    pub fn new(scale: f32) -> GravityScalerAction {
        let held = if LOWEST > scale {
            LOWEST
        } else if scale > HIGHEST {
            HIGHEST
        } else {
            scale
        };
        GravityScalerAction { scale: held }
    }

    /// applyAction `0x42EF20(stepInfo)`: nothing for a fixed or keyframed body or one outside a world;
    /// else k = ((scale − 1.0)·dt)·mass (SSE, the mass from getMass `FUN_008DF470`), the impulse
    /// (k·g.x, g.y·k, k·g.z, g.w·k) of the world's gravity g, a wake `FUN_008DDA50` and the motion's
    /// applyLinearImpulse (slot `+0x48`).
    pub fn apply(&self, target: &mut dyn ActionBody, info: &StepInfo) {
        let motion_type = target.motion().motion_type;
        if !attaches_to(motion_type) || !target.in_world() {
            return;
        }
        let g = target.gravity();
        let k = ((self.scale - 1.0) * info.delta_time) * target.motion().mass();
        let impulse = [k * g[0], g[1] * k, k * g[2], g[3] * k];
        target.wake();
        target.apply_linear_impulse(impulse);
    }
}
