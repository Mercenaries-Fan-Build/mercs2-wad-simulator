//! The on-foot mapper `FUN_0069C100` (vtable `0xBCE550`, built by the on-foot state's enter
//! `FUN_006AA5B0`): this frame's input record ([`InputRecord`]) into the records the hero's physics
//! actor and the human camera take ([`docs/reverse_engineer/controls/onfoot_velocity_and_camera.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/onfoot_velocity_and_camera.md) and
//! [`README.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/README.md) §3 of the notes repo; pc-v10 addresses).
//!
//! * **Move** (`0x69C733`–`0x69C746`): `X = ax(9, 10)` (MoveLeft − MoveRight), `Y = ax(11, 12)`
//!   (Forward − Backward); Walk held scales `Y` by 0.4 (`[0xBA8724]`); the move is
//!   `X·(fz, 0, −fx) + Y·f` with `f` the camera's flattened look; zero during the 0.25 s after a crouch
//!   starts; a move shorter than 0.25 is lengthened to 0.25 (`0x0625` its square).
//! * **Look** (`0x69C532`–`0x69C564`, `0x69C44B`–`0x69C4D5`): the right stick `ax(14, 13)` yaw and
//!   `ax(15, 16)` pitch, and the mouse × its sensitivity, which is read without the mask and so still
//!   turns the camera under `Player.SetInputEnabled(false)`.
//! * **Sprint** (`0x69D350`): Sprint pressed or held with none of PrimaryAttack, SecondaryAttack and
//!   Crouch pressed or held posts the sprint request and the neutral stance.
//! * **Jump** (`0x69D458`–`0x69D596`): Jump pressed within the physics actor's jump grace
//!   ([`PlayerController::may_jump`]) gives `JumpMoving` or `JumpStationary` and the jump.
//! * **Aim stance**: PrimaryAttack pressed with a weapon stamps the aim time and posts the aim stance
//!   (`0x69D8B9`, `0x69D93E`); the stance falls back to neutral once the stamp is older than
//!   `ControllerPlayer.TimeForAimState` (`0x69C95C`–`0x69C9AE`).
//! * **Crouch** (`0x69DF4F`, `0x69E092`, `0x69E1C1`–`0x69E2DD`): hold to crouch. Upright and not
//!   firing, Crouch pressed or held crouches, locks the move for 0.25 s and, with `Player.SetAimMode`
//!   on (`player+0x464`), posts the aim stance, as it does each frame Crouch stays held while moving;
//!   crouched with Crouch let go, the hero stands. The camera hears Crouch held or not every frame.
//!
//! Not modelled, for the reads they rest on are not done: the state graph's action gate on sprint
//! (Action `Idle`), the second jump gate (`FUN_004244E0`, ≥ 1 s between jumps while `proxy+0xC4` >
//! 0.3), the scripted move-to and the in-vehicle posture's branches, the underwater facing, the
//! in-PMC mask (`player+0x463`), the reticle's offset in the aim ray (`Player+0x118`: the aim is the
//! camera's look here), and the jump's lag behind the press (the take-off waits for the jump
//! animation's "Jump" event, `FUN_0068A2C0`, whose source is not read: here it is the same frame).

use mercs2_core::glam::Vec3;

use crate::human_camera::message;
use crate::player::{Gait, JumpCommand, LocomotionInput, PlayerController, Stance};
use crate::vehicle::controls::{look, pad, CameraRecord, InputRecord};

/// The mask the on-foot state's mapper reads under (`FUN_006AA740`, the state's `vt+0x3C`): bits 1–22
/// and 25 (Walk).
pub const ON_FOOT_MASK: u64 = 0x027F_FFFE;

/// The pad bytes the on-foot mapper reads besides the vehicle mappers' ([`pad`]).
pub mod onfoot_pad {
    /// `Sprint`.
    pub const SPRINT: u8 = 19;
    /// `PrimaryAttack`.
    pub const PRIMARY_ATTACK: u8 = 20;
    /// `Walk`.
    pub const WALK: u8 = 25;
}

/// Walk held scales the forward axis by this (`[0xBA8724]`).
const WALK_SCALE: f32 = 0.4;
/// A move shorter than this is lengthened to it (its square `0.0625`).
const MIN_MOVE: f32 = 0.25;
/// The move lock after a crouch starts, seconds.
const CROUCH_MOVE_LOCK: f32 = 0.25;

/// What the mapper reads of the world besides the input record.
#[derive(Clone, Copy)]
pub struct OnFootContext<'a> {
    /// The hero's physics actor.
    pub player: &'a PlayerController,
    /// The hero's stance, its RTHuman `+0x3C` bits 0–1 ([`PlayerController::stance`]); `None` without the record.
    pub stance: Option<Stance>,
    /// The rendered camera's look direction: the move's basis, and the aim.
    pub look: Vec3,
    /// The hero holds a weapon that fires.
    pub armed: bool,
    /// `player+0x464`, `Player.SetAimMode`.
    pub aim_mode: bool,
    /// The hero template's `ControllerPlayer.TimeForAimState`.
    pub time_for_aim_state: f32,
}

/// One frame of the mapper's output.
#[derive(Clone, Debug)]
pub struct OnFootFrame {
    /// For the hero's physics actor.
    pub locomotion: LocomotionInput,
    /// The jump command given to the state graph, when the hero jumps.
    pub jump: Option<JumpCommand>,
    /// For the human camera, in order.
    pub camera: Vec<CameraRecord>,
}

/// The mapper's own state.
#[derive(Clone, Debug, Default)]
pub struct OnFootMapper {
    clock: f64,
    /// `mapper+0x10`: when PrimaryAttack last stamped the aim stance.
    aim_stamp: Option<f64>,
    /// `mapper+0x26` / `+0x28`: the move lock's time left.
    move_lock: f32,
    /// The posture the mapper has asked the state graph for: crouched (`Crouch`, `0xE861BC73`) or
    /// upright (`Stand`, `0xAB3B572B`).
    pub crouched: bool,
}

impl OnFootMapper {
    /// Map a frame of `dt` seconds.
    pub fn map(&mut self, rec: &InputRecord, ctx: OnFootContext, dt: f32) -> OnFootFrame {
        use onfoot_pad::{PRIMARY_ATTACK, SPRINT, WALK};
        self.clock += dt as f64;
        let mut camera = vec![
            CameraRecord { h0: 0, h1: 0, id: look::YAW, value: rec.axis(pad::LOOK_RIGHT, pad::LOOK_LEFT) },
            CameraRecord { h0: 0, h1: 0, id: look::PITCH, value: rec.axis(pad::LOOK_UP, pad::LOOK_DOWN) },
            CameraRecord { h0: 0, h1: 0, id: look::MOUSE_X, value: rec.mouse[0] * rec.mouse_scale },
            CameraRecord { h0: 0, h1: 0, id: look::MOUSE_Y, value: rec.mouse[1] * rec.mouse_scale },
        ];
        let either = |i: u8| rec.pressed(i) || rec.held(i);

        // The aim stance's end.
        let mut stance = None;
        if ctx.stance == Some(Stance::Aim) && self.aim_stamp.is_none_or(|at| self.clock - at > ctx.time_for_aim_state as f64) {
            stance = Some(Stance::Neutral);
        }

        // The move.
        let x = rec.axis(pad::MOVE_LEFT, pad::MOVE_RIGHT);
        let mut y = rec.axis(pad::FORWARD, pad::BACKWARD);
        if rec.held(WALK) {
            y *= WALK_SCALE;
        }
        let f = Vec3::new(ctx.look.x, 0.0, ctx.look.z).normalize_or_zero();
        let mut mv = Vec3::new(f.z, 0.0, -f.x) * x + f * y;
        if self.move_lock > 0.0 {
            mv = Vec3::ZERO;
            self.move_lock -= dt;
        }
        let m2 = mv.length_squared();
        if !(m2 > 0.0) {
            mv = Vec3::ZERO;
        } else if MIN_MOVE * MIN_MOVE > m2 {
            mv = mv.normalize() * MIN_MOVE;
        }

        // Sprint.
        let sprint = either(SPRINT) && !either(PRIMARY_ATTACK) && !either(pad::SECONDARY_ATTACK) && !either(pad::CROUCH);
        if sprint {
            stance = Some(Stance::Neutral);
        }

        // Jump.
        let jump = (rec.pressed(pad::JUMP) && ctx.player.may_jump()).then(|| JumpCommand::of_move(mv));

        // The aim stance on a shot.
        if rec.pressed(PRIMARY_ATTACK) && ctx.armed {
            self.aim_stamp = Some(self.clock);
            stance = Some(Stance::Aim);
        }

        // Crouch.
        if !self.crouched {
            if either(pad::CROUCH) && !rec.held(PRIMARY_ATTACK) {
                self.crouched = true;
                self.move_lock = CROUCH_MOVE_LOCK;
                if ctx.aim_mode {
                    stance = Some(Stance::Aim);
                }
            }
        } else if !either(pad::CROUCH) {
            self.crouched = false;
        } else if ctx.aim_mode && ctx.player.gait != Gait::Still {
            stance = Some(Stance::Aim);
        }
        let crouch = if rec.held(pad::CROUCH) { message::CROUCH_HELD } else { message::CROUCH_RELEASED };
        camera.push(CameraRecord { h0: 0, h1: 0, id: crouch, value: 0.0 });

        OnFootFrame {
            locomotion: LocomotionInput { move_dir: mv, sprint, jump: jump.is_some(), crouch: self.crouched, stance, aim: ctx.look },
            jump,
            camera,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vehicle::controls::{action, PAD_LEN};

    fn record(keys: &[usize], previous_held: u32) -> InputRecord {
        let mut held = [false; 25];
        for &k in keys {
            held[k] = true;
        }
        InputRecord::new([0; PAD_LEN], held, [0.0, 0.0], 0.18, ON_FOOT_MASK, previous_held)
    }

    fn hero() -> PlayerController {
        let mut p = PlayerController::new(Vec3::ZERO);
        p.activate(mercs2_formats::human_physics::HumanPhysics {
            mass: 100.0,
            proxy_capsule_radius: 0.4,
            proxy_capsule_height: 1.8,
            proxy_capsule_crouch_height: 1.1,
            static_friction: 0.0,
            dynamic_friction: 1.0,
            character_strength: 500.0,
            jump_height: 1.0,
            upright_walk_speed: 1.5,
            upright_jog_speed: 4.5,
            upright_run_speed: 5.5,
            upright_sprint_speed: 10.0,
            swim_walk_speed: 1.0,
            swim_jog_speed: 2.0,
            swim_run_speed: 3.0,
            swim_sprint_speed: 5.0,
            carry_walk_speed: 1.5,
            carry_jog_speed: 2.9,
            crouch_walk_speed: 1.5,
            max_air_speed: 10.0,
            max_fall_speed: 3.0,
            max_rotation_speed: 700.0,
            gravity: 16.5,
            impassable_slope_angle: 45.0,
            fall_distance_light: 5.0,
            fall_distance_heavy: 15.0,
            fall_distance_death: 30.0,
            fall_damage_light: 10.0,
            fall_damage_heavy: 50.0,
            stagger_cooldown: 0.0,
            stagger_reset_seconds: 1.0,
            jump_grace_seconds: 0.3,
            toss_getup_seconds: 3.0,
        });
        p
    }

    fn ctx(player: &PlayerController) -> OnFootContext<'_> {
        OnFootContext { player, stance: Some(Stance::Neutral), look: Vec3::Z, armed: true, aim_mode: true, time_for_aim_state: 2.0 }
    }

    const DT: f32 = 1.0 / 60.0;

    /// W runs along the camera's look; the Walk key makes it 0.4; A goes to the camera's left (+X when
    /// looking along +Z, the render mirroring X) at full length, Walk or not.
    #[test]
    fn the_move_is_camera_relative_with_walk_on_forward_only() {
        let p = hero();
        let mut m = OnFootMapper::default();
        assert_eq!(m.map(&record(&[action::FORWARD], 0), ctx(&p), DT).locomotion.move_dir, Vec3::Z);
        let walk = 22;
        assert!((m.map(&record(&[action::FORWARD, walk], 0), ctx(&p), DT).locomotion.move_dir - Vec3::Z * 0.4).length() < 1e-6);
        assert_eq!(m.map(&record(&[action::MOVE_LEFT, walk], 0), ctx(&p), DT).locomotion.move_dir, Vec3::X);
    }

    /// A stick move under 0.25 is lengthened to 0.25.
    #[test]
    fn a_short_move_is_lengthened() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let mut device = [0u8; PAD_LEN];
        device[pad::FORWARD as usize] = 20;
        let rec = InputRecord::new(device, [false; 25], [0.0, 0.0], 0.18, ON_FOOT_MASK, 0);
        assert!((m.map(&rec, ctx(&p), DT).locomotion.move_dir.length() - 0.25).abs() < 1e-6);
    }

    /// Jump on its press only; the command splits at |move|² = 0.5625.
    #[test]
    fn jump_on_the_press() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let first = record(&[action::JUMP, action::FORWARD], 0);
        assert_eq!(m.map(&first, ctx(&p), DT).jump, Some(JumpCommand::Moving));
        let held = record(&[action::JUMP, action::FORWARD], first.held);
        assert_eq!(m.map(&held, ctx(&p), DT).jump, None);
        assert_eq!(m.map(&record(&[action::JUMP], 0), ctx(&p), DT).jump, Some(JumpCommand::Stationary));
    }

    /// Crouch held crouches, locks the move for a quarter second, posts the aim stance and tells the
    /// camera; let go, the hero stands.
    #[test]
    fn hold_to_crouch() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let out = m.map(&record(&[action::CROUCH, action::FORWARD], 0), ctx(&p), DT);
        assert!(out.locomotion.crouch);
        assert_eq!(out.locomotion.stance, Some(Stance::Aim));
        assert_eq!(out.camera.last().map(|r| r.id), Some(message::CROUCH_HELD));
        let out = m.map(&record(&[action::CROUCH, action::FORWARD], 1 << pad::CROUCH), ctx(&p), DT);
        assert_eq!(out.locomotion.move_dir, Vec3::ZERO, "the move lock");
        let mut out = out;
        for _ in 0..16 {
            out = m.map(&record(&[action::CROUCH, action::FORWARD], 1 << pad::CROUCH), ctx(&p), DT);
        }
        assert_eq!(out.locomotion.move_dir, Vec3::Z, "the lock is over");
        let out = m.map(&record(&[action::FORWARD], 1 << pad::CROUCH), ctx(&p), DT);
        assert!(!out.locomotion.crouch);
        assert_eq!(out.camera.last().map(|r| r.id), Some(message::CROUCH_RELEASED));
    }

    /// Sprint is requested with Sprint held and nothing blocking it.
    #[test]
    fn sprint_requests() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let sprint = 23;
        let out = m.map(&record(&[sprint, action::FORWARD], 0), ctx(&p), DT);
        assert!(out.locomotion.sprint && out.locomotion.stance == Some(Stance::Neutral));
        let primary = 4;
        assert!(!m.map(&record(&[sprint, primary, action::FORWARD], 0), ctx(&p), DT).locomotion.sprint);
    }

    /// Masked (`Player.SetInputEnabled(false)`), nothing moves but the mouse still looks.
    #[test]
    fn disabled_input_keeps_the_mouse() {
        let p = hero();
        let mut m = OnFootMapper::default();
        let mut keys = [false; 25];
        keys[action::FORWARD] = true;
        let rec = InputRecord::new([0; PAD_LEN], keys, [12.0, 0.0], 0.18, 0, 0);
        let out = m.map(&rec, ctx(&p), DT);
        assert_eq!(out.locomotion.move_dir, Vec3::ZERO);
        assert!((out.camera[2].value - 12.0 * 0.18).abs() < 1e-6);
    }
}
