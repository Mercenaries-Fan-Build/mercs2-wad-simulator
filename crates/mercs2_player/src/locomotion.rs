//! `PlayerController` — the hero's on-foot locomotion: the per-frame update of its physics actor
//! (`FUN_00428C70`, vtable `0xBA8D90`) as the pc-v10 executable runs it, over the ground and water
//! probes of [`LocomotionQuery`].
//!
//! The read is [`docs/reverse_engineer/controls/onfoot_velocity_and_camera.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/controls/onfoot_velocity_and_camera.md) of the notes repo (§1,
//! §2); the addresses below are pc-v10 virtual addresses. In the binary's order, each frame:
//!
//! 1. The on-foot mapper's records arrive (`FUN_00426D90`): the move vector (kind 1, clamped to length
//!    1), the facing target (kind 2), the stance (kind 3), the jump (kind 4, `hkpCharacterInput.wantJump`)
//!    and the sprint request (kind 5, which only sets the flag; the sprint gate clears it).
//! 2. The velocity direction becomes the move direction whenever the move is longer than `1e-4`
//!    (`FUN_0042A2F0`, `0x42AB00`–`0x42AB64`), and is kept with no input.
//! 3. The gait and its speed fraction from the move's length (`FUN_00427B80`), against the hero
//!    template's `_HumanPhysics` speeds over their maximum, with thresholds at their midpoints
//!    (`FUN_0042BB50`): walk, jog, run, and sprint lerped from the run fraction to the sprint fraction
//!    by the sprint ramp vector; crouched, the crouch-walk fraction for any move past the first
//!    threshold.
//! 4. The sprint gate and ramp (`FUN_0042B9C0`), the start ramp (`FUN_00427DD0`) and the run-stop skid
//!    (`FUN_0042B3E0`).
//! 5. The character state machine (`hkpCharacterContext::update` `0x94D420`: each state's transition
//!    first, its update only when the state did not change): on the ground, the velocity is moved
//!    toward `direction · fraction · maxSpeed` by `hkpCharacterMovementUtil::calculateMovement`
//!    (`0x94C890`) with gain 0.95 and a step of at most 200·dt; leaving the ground drops the vertical
//!    velocity and goes to the air state (`0x94CD30`); a jump sets the take-off velocity
//!    `√(2·Gravity·JumpHeight)` up on the jumping state's first update (`0x951D60`); in the air the
//!    same movement with `MaxAirSpeed`, gain 0.07 and 50·dt keeps the vertical velocity and adds
//!    gravity (`0x94D7E0`).
//! 6. The air time (`FUN_0042ADB0`, `0x42AEAC`–`0x42AF00`) and the body facing (`FUN_00429F00`): an
//!    angular velocity that accelerates toward the target up to `MaxRotationSpeed`.
//!
//! What the query stands in for: retail's `hkpCharacterProxy` decides support by its own casts; here a
//! character is supported when the ground the query reports is under its feet, or within the step
//! height below them while it was standing (so it follows a slope down). The moving bodies (vehicles, dynamic
//! props, other humans) are the character pass's, which runs after this step from where it left the character
//! (`mercs2_physics::hkp::character::character_pass`, [`PlayerController::moved`]). The swim states (Havok states
//! 5 and 6, `0x41F6E0` / `0x41F8D0`) are not read; swimming keeps its eased stand-in speed.

use std::f32::consts::{PI, TAU};

use mercs2_core::glam::{Quat, Vec3};
use mercs2_core::retention::smooth_vec3;
use mercs2_core::{AnimState, Entity, HumanState, LocomotionQuery, RtHuman, SwimConfig, SwimState, Transform, World};
use mercs2_formats::human_physics::HumanPhysics;

/// The character's on-foot locomotion clips, resolved from its template's animation identity and
/// what it carries (`mercs2_engine::game_world::HumanAnimData`) — never fixed hashes: every merc and
/// every equipment class has its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocomotionClips {
    pub idle: u32,
    pub walk: u32,
    pub run: u32,
}

/// The ground state's gain (`[0xB5AF50]`) and maximum acceleration (`[0xB58A1C]`), set by its
/// constructor `FUN_0094CE90`.
const GROUND_GAIN: f32 = 0.95;
const GROUND_ACCELERATION: f32 = 200.0;
/// The air state's gain, set by `HumanPhysics::Activate` (`[0xBEB4D0]`, `0x426067`), and its maximum
/// acceleration (`[0xB5AF64]`, constructor `0x94D7B0`).
const AIR_GAIN: f32 = 0.07;
const AIR_ACCELERATION: f32 = 50.0;
/// The start ramp's rise time (`[0xDFD668]`) and its stop hold (`[0xDFD66C]`).
const START_TIME: f32 = 0.06;
const STOP_HOLD: f32 = 0.25;
/// The epsilon the actor's tests use (`[0xB977F8]`).
const EPSILON: f32 = 1e-4;
/// The sprint gate: the move's squared length above 0.25 (`[0xBBC7EC]`) and more than 1 s
/// (`[0xB9B664]`) since the sprint stamp; the ramp's retention while sprinting (`[0xBEAA88]`) and
/// otherwise (`[0xBBC7EC]`).
const SPRINT_MOVE_SQUARED: f32 = 0.25;
const SPRINT_DELAY: f64 = 1.0;
const RAMP_KEEP: f32 = 0.925;
const RAMP_DROP: f32 = 0.25;
/// The run-stop skid: it starts between 0.05 s (`[0xDFD65C]`) and 0.25 s (`[0xDFD660]`) after the
/// last frame at run speed, after a streak longer than 0.25 s (`[0xDFD664]`), and lasts 0.25 s
/// (`[0xDFD640]`, `[0xDFD644]`).
const SKID_DELAY: f64 = 0.05;
const SKID_WINDOW: f64 = 0.25;
const SKID_STREAK: f64 = 0.25;
const SKID_TIME: f32 = 0.25;
/// The skid of someone with an `Ai` record (`[0xDFD650]`).
const SKID_TIME_AI: f32 = 0.4;
/// The events `FUN_0042B3E0` posts: the skid begins (`0x42B65E`, `pandemic_hash_m2("RunStop")`), or a move ends it
/// (`0x42B481`).
pub const EVENT_RUN_STOP: u32 = 0x74C3_9348;
pub const EVENT_RUN_STOP_LEFT: u32 = 0xAADA_50DB;
/// How the move of someone with an `Ai` record follows what his mind wants (`0x42A70A`): it grows by 7.5 m/s² (`[0xDFD5F8]`)
/// and shrinks by 1000 (`[0xDFD5FC]`); faster than 1.75 m/s (`[0xDFD604]`) it turns by π a second at most (`[0xDFD600]`);
/// and a move the other way (a cosine below −0.866, `[0xDFD60C]`) from more than 0.5 m/s (`[0xDFD608]`) stops him first.
const LEAD_UP: f32 = 7.5;
const LEAD_DOWN: f32 = 1000.0;
const LEAD_TURN: f32 = PI;
const LEAD_TURNS_ABOVE: f32 = 1.75;
const LEAD_BACK: f32 = -0.866;
const LEAD_BACK_ABOVE: f32 = 0.5;
/// The facing: angular acceleration 50 rad/s² (`[0xDFD670]`), 10 while the start ramp rises
/// (`[0xDFD674]`), 10000 in the aim stance (`[0xDFD678]`); no turn once the facing's dot with the
/// target passes 0.9999 (`[0xBEAA74]`); the cap in the air, 0.8 rad/s (`[0xB9852C]`).
const TURN_ACCELERATION: f32 = 50.0;
const TURN_ACCELERATION_STARTING: f32 = 10.0;
const TURN_ACCELERATION_AIM: f32 = 10000.0;
const TURN_DONE: f32 = 0.9999;
const TURN_CAP_IN_AIR: f32 = 0.8;
/// The facing's angle steps: the 8192-entry sine table (`[0xBEA9A8]`, `0xCF2900`).
const FACING_STEPS: f32 = 8192.0;
/// The facing target only follows a move whose squared length passes 0.01 (mapper `FUN_0069C100`,
/// `0x69CBE1`–`0x69CDB7`).
const FACING_MOVE_SQUARED: f32 = 0.01;
/// The capsule the collide-and-slide query sweeps steps this high.
const STEP: f32 = 0.5;
/// How far below the feet the ground query looks.
const LAND_PROBE: f32 = 4.0;
/// Swim stand-in: planar swim speed, its easing, the chest-deep rest waterline the body floats to
/// (feet this far below the surface), and how fast buoyancy eases the body to that line. The swim
/// states are not read.
const SWIM_SPEED: f32 = 2.6; // m/s
const SWIM_ACCEL: f32 = 12.0; // m/s²
const SWIM_DECEL: f32 = 16.0; // m/s²
const SWIM_WATERLINE: f32 = 1.2; // m — feet depth at the floating rest line
const BUOYANCY_RATE: f32 = 4.0; // m/s vertical ease toward the waterline
/// Clip playback follows the speed over the playing clip's root speed within this range.
const FOOT_SYNC: (f32, f32) = (0.8, 1.2);

/// The action kind 3 hands the HumanStateMachine setter `0x68CC00` (`push 0xB4DA003B` at `0x426F42`; the Idle action of the
/// NPC-actors notes, `blend_graph.md` §2.1b).
const SETTER_ACTION: u32 = 0xB4DA_003B;

/// The stance bits of the character (`RTHuman+0x3C` & 3), which the mapper posts as kind 3.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stance {
    /// 0: neither aiming nor sprint-blocked.
    #[default]
    Neutral,
    /// 2: the aim stance (`ControllerPlayer.TimeForAimState` names it): the body turns to the aim at
    /// once and the sprint gate is shut.
    Aim,
}

impl Stance {
    /// The bits kind 3 writes into `RTHuman+0x3C` bits 0–1.
    pub fn bits(self) -> u16 {
        match self {
            Stance::Neutral => 0,
            Stance::Aim => 2,
        }
    }

    /// The stance `RTHuman+0x3C` bits 0–1 hold. Only kind 3 writes them (`0x426F2A`), from what the mapper posts (0 or 2):
    /// 1 or 3 is an error.
    pub fn of_bits(bits: u16) -> Result<Stance, String> {
        match bits & 3 {
            0 => Ok(Stance::Neutral),
            2 => Ok(Stance::Aim),
            b => Err(format!("RTHuman +0x3C stance bits {b}: only kind 3 writes them, and the mapper posts 0 or 2")),
        }
    }
}

/// The gait `FUN_00427B80` picks (`RTHuman+0x3C` bits 2–4 carry it to the animation side).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gait {
    #[default]
    Still,
    Walk,
    Jog,
    Run,
    Sprint,
}

/// The two jump commands the mapper gives the state graph on a jump (`FUN_00423D10`): `JumpMoving`
/// (`0x4BB71A5F`) when the move's squared length passes 0.5625 (`[0xBEAE54]`), else `JumpStationary`
/// (`0x5CBC3867`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JumpCommand {
    Moving,
    Stationary,
}

impl JumpCommand {
    /// The command for a jump with the move vector `move_dir`.
    pub fn of_move(move_dir: Vec3) -> JumpCommand {
        if move_dir.length_squared() > 0.5625 {
            JumpCommand::Moving
        } else {
            JumpCommand::Stationary
        }
    }
}

/// The character state (`hkpCharacterContext`'s current state; ids from `HumanPhysics::Activate`
/// `0x425FA0`–`0x426193`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharacterState {
    /// 0: on the ground (vtable `0xBA8CE4`).
    OnGround,
    /// 1: jumping (`0xB5B07C`); `impulse` is whether the take-off has been applied.
    Jumping { impulse: bool },
    /// 2: in the air (vtable `0xBA8F1C`).
    InAir,
    /// 5: swimming (vtable `0xBA8F3C`, update `0x41F6E0`, not read: the swim stand-in runs).
    Swimming,
}

/// The controller's own state `[ctrl+0x170]` (`0x42ADB0..0x42AEAC`, PROVEN bytes, `ws-fixes2/dis_42add9.txt`), what the state
/// events of `0x42B180` follow: 0 on the ground, 1 jumping, 2 in the air, 3 falling, 4 and 5 the two swims.
pub type AirState = u8;
/// The vertical speed below which an airborne character is Falling, `[0xBEB4C4]` (`-12.0`).
pub const FALLING_SPEED: f32 = -12.0;
/// The speed along the facing above which a grounded character is MovingOnGround, `[0xBBB7B4]` (`2.5`).
pub const MOVING_ON_GROUND_SPEED: f32 = 2.5;
/// The events `0x42B180` posts (`FUN_00423D10`, `{guid, event, 0}`) when `[+0x170]` differs from `[+0x174]`, by the new state
/// (the jump table `0x42B3C0`): `pandemic_hash_m2` of `MovingOnGround` / `OnGround`, `JumpInAir`, `InAir`, `Falling`.
pub const EVENT_MOVING_ON_GROUND: u32 = 0x190F_4575;
pub const EVENT_ON_GROUND: u32 = 0xAAF6_8AD3;
pub const EVENT_JUMP_IN_AIR: u32 = 0xEDBF_CB78;
pub const EVENT_IN_AIR: u32 = 0x4416_D310;
pub const EVENT_FALLING: u32 = 0x1F8C_36E6;

/// The state update `0x42ADB0..0x42AEAC` from the hkp character state: on the ground 0, jumping 1, in the air 3 when the vertical
/// speed `vy` is below [`FALLING_SPEED`] else 2. The swim and the two states the exe leaves unchanged (climbing, flying) keep
/// `previous` here: the port's swim runs its own machine and posts no swim event. The branch the exe takes with the byte
/// `[+0x3E9]` set (a state-holding test on the vertical speed) and the flag `[+0x2F4]` (it forces InAir over Falling) are
/// not read and not modelled.
pub fn air_state(state: CharacterState, vy: f32, previous: AirState) -> AirState {
    match state {
        CharacterState::OnGround => 0,
        CharacterState::Jumping { .. } => 1,
        CharacterState::InAir if FALLING_SPEED > vy => 3,
        CharacterState::InAir => 2,
        CharacterState::Swimming => previous,
    }
}

/// `0x42B180`: the event of a state change (`current != previous`); none when equal. The grounded one is MovingOnGround when
/// `facing_speed`, the velocity along the facing (`0x42B1BC..0x42B21D`), is above [`MOVING_ON_GROUND_SPEED`].
pub fn air_event(current: AirState, previous: AirState, facing_speed: f32) -> Option<u32> {
    if current == previous {
        return None;
    }
    match current {
        0 if facing_speed > MOVING_ON_GROUND_SPEED => Some(EVENT_MOVING_ON_GROUND),
        0 => Some(EVENT_ON_GROUND),
        1 => Some(EVENT_JUMP_IN_AIR),
        2 => Some(EVENT_IN_AIR),
        3 => Some(EVENT_FALLING),
        _ => None,
    }
}

/// Seconds per tick of the game clock `[0xDCBAD4]`: `[0xF800AC]`, `0x39AEC33E` (1/3000).
pub const SECONDS_PER_TICK: f32 = f32::from_bits(0x39AE_C33E);

/// `FUN_00423E70`, a stamp of the actor (`{start, &clock}` at `PA+0x1B4`, `PA+0x1BC` or `PA+0x1C4`, the pointer at `+4`
/// being `&0xDCBAD4`): the ticks since `start` as seconds, `f32(clock - start) · 1/3000`. `clock` is the word the
/// stamp's pointer points to, `None` for a null pointer, which gives 0. The difference wraps at 32 bits and converts as
/// a signed word. The port's own timers (`clock`, `sprint_stamp`, `last_fast`, `streak_start`) hold `f64` seconds
/// instead and take the difference inline.
pub fn stamp_seconds(start: i32, clock: Option<i32>) -> f32 {
    match clock {
        Some(now) => now.wrapping_sub(start) as f32 * SECONDS_PER_TICK,
        None => 0.0,
    }
}

/// `FUN_0041F030` (`esi` = the vector): whether a component of `v` is a NaN. The exe widens each float to a double and
/// calls the C runtime's `_isnan` (`[0xB052F0]`) on x, y, z in turn; a quiet or signalling NaN is one either way.
pub fn has_nan(v: Vec3) -> bool {
    v.x.is_nan() || v.y.is_nan() || v.z.is_nan()
}

/// One frame of what the on-foot mapper posts to the hero's physics actor.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocomotionInput {
    /// Kind 1: the move vector in the world's XZ plane, camera relative; the controller clamps it to
    /// length 1.
    pub move_dir: Vec3,
    /// Kind 5: the sprint request. It sets the sprint flag; only the sprint gate clears it.
    pub sprint: bool,
    /// Kind 4: the jump (`wantJump`), already gated by the mapper ([`PlayerController::may_jump`]).
    pub jump: bool,
    /// The posture the state graph holds: crouched (the capsule's mode 1) or upright (mode 0).
    pub crouch: bool,
    /// Kind 3: the stance posted this frame.
    pub stance: Option<Stance>,
    /// The aim direction (`Player+0x13C`, the ray from the camera through the reticle): the facing
    /// target in the aim stance, flattened.
    pub aim: Vec3,
}

/// The run-stop skid in progress (`RTHuman+0x3E` bit 1): its progress, duration and speed fraction.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Skid {
    progress: f32,
    duration: f32,
    speed: f32,
}

/// The hero's physics actor: locomotion state and the entity it drives.
pub struct PlayerController {
    pub pos: Vec3,
    /// Facing, radians: 0 along +Z, positive toward +X.
    pub yaw: f32,
    /// The velocity (m/s).
    pub velocity: Vec3,
    /// Origin-to-lowest-vertex feet offset (so the avatar stands ON the ground sample).
    pub foot: f32,
    /// The root stride speeds of the walk and run clips, measured at load, and their durations: the
    /// clip choice and its playback rate follow the speed against them.
    pub walk_clip_speed: f32,
    pub run_clip_speed: f32,
    pub dur_walk: f32,
    pub dur_run: f32,
    /// The resolved locomotion clips. `None` until the avatar loads; [`PlayerController::update`]
    /// refuses to run without them.
    pub clips: Option<LocomotionClips>,
    /// Swimming locomotion clip (shared human swim anim, resolved at load). `0` = none loaded → the
    /// locomotion clips are used while swimming.
    pub swim_clip: u32,
    pub entity: Option<Entity>,
    /// Swim FSM state driven by the watermap (feet-depth → OnLand/Wading/Swimming/Submerged).
    pub swim: SwimState,
    /// The hero template's `_HumanPhysics` record. `None` until the hero loads;
    /// [`PlayerController::update`] refuses to run without it.
    physics: Option<HumanPhysics>,
    /// The state machine's state.
    pub state: CharacterState,
    /// The gait of the last update.
    pub gait: Gait,
    /// The capsule mode the ground state runs (`OnGround+0x18`): crouched or not.
    pub crouched: bool,
    /// `PA+0x140`, `PA+0x228`, `PA+0x14C`: the move vector, the velocity direction, the facing target.
    move_vec: Vec3,
    direction: Vec3,
    facing_target: Vec3,
    /// `PA+0x16C`: the facing's angular velocity.
    omega: f32,
    /// `PA+0x15D`, `PA+0x1D4`: the sprint flag and ramp vector.
    sprint: bool,
    ramp: Vec3,
    /// `PA+0x184`, `PA+0x188`: the start ramp's state (0 idle, 1 starting, 2 moving, 3 stopping) and
    /// time in it.
    start_state: u8,
    start_time: f32,
    /// The skid's stamps (`PA+0x1B4` last frame at run speed, `PA+0x1BC` the streak's start, `PA+0x1B1`
    /// the sprint flag then) and the skid itself.
    last_fast: Option<f64>,
    streak_start: f64,
    fast_sprinting: bool,
    skid: Option<Skid>,
    /// `PA+0x418`: he has an `Ai` record (`0x42635E`), and his mind moves him, not a pad.
    pub minded: bool,
    /// The aim he was told last.
    looks: Vec3,
    /// He has not turned there yet.
    told: bool,
    /// `PA+0x160`: his last move, as [`Self::lead`] left it.
    led: Vec3,
    /// What the step posted to his state machine (`0x423D10`); whoever runs the step takes it.
    pub posts: Vec<u32>,
    /// `PA+0x17C`, `PA+0x178`: the air time (−1 while supported) and whether the last update was
    /// airborne.
    air_time: f32,
    airborne: bool,
    /// The game clock (`0xDCBAD4`, seconds) and the sprint stamp (`PA+0x1C4`, set on activation).
    clock: f64,
    sprint_stamp: f64,
    /// The height of the moving body under its feet ([`PlayerController::moved`]): ground beside the query's.
    body_ground: Option<f32>,
    /// That height was the ground of the last update.
    stood_on_body: bool,
    /// [`PlayerController::stepped_from`].
    stepped_from: Vec3,
    /// `PA+0x19D`: the aim record's mode is on ([`PlayerController::aim_record`]).
    pub aim_on: bool,
    /// `PA+0x1B0`: set by an aim record of kind 3 while the mode is on and the human's `RtHuman` flag word `+0x3E` has bit 1.
    pub aim_hold: bool,
    /// `PA+0x170`, `PA+0x174`: the air state ([`AirState`]) and the one before it (the constructor `0x4255C0` sets both to 0).
    pub air_state: AirState,
    pub air_previous: AirState,
    /// `PA+0x41A`: a byte the constructor clears and [`PlayerController::reset_air`] clears.
    pub flag_41a: bool,
    /// `PA+0x1CC` (a word, `i32::MAX` at construction) and `PA+0x1D0` (a float, 0 at construction).
    pub word_1cc: i32,
    pub float_1d0: f32,
}

/// `a` wrapped to [−π, π).
fn wrap(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

/// `hkpCharacterMovementUtil::calculateMovement` (`0x94C890`) over a flat surface at rest: the
/// difference between the desired velocity (horizontal) and the velocity, its normal component
/// included (`0x94CB9C`–`0x94CBAE`); when `gain·|diff|² > maxΔ²` (`0x94CBD2`–`0x94CBF4`) the step is
/// `maxΔ` along it (`0x94CC56`–`0x94CC89`, where the gain cancels), else `gain·diff`.
fn movement(velocity: Vec3, desired: Vec3, gain: f32, max_delta: f32) -> Vec3 {
    let diff = Vec3::new(desired.x, 0.0, desired.z) - velocity;
    let d = diff.length_squared();
    let step = if gain * d > max_delta * max_delta { diff * (max_delta / gain / d.sqrt()) * gain } else { diff * gain };
    velocity + step
}

/// A unit direction's heading, as [`PlayerController::yaw`].
fn heading(v: Vec3) -> f32 {
    v.x.atan2(v.z)
}

impl PlayerController {
    /// A controller at `spawn_pos`, facing +Z, idle. The physics record, clips, foot and entity are
    /// filled when the hero loads.
    pub fn new(spawn_pos: Vec3) -> Self {
        PlayerController {
            pos: spawn_pos,
            yaw: 0.0,
            velocity: Vec3::ZERO,
            foot: 0.0,
            walk_clip_speed: 0.0,
            run_clip_speed: 0.0,
            dur_walk: 1.0,
            dur_run: 1.0,
            clips: None,
            swim_clip: 0,
            entity: None,
            swim: SwimState::OnLand,
            physics: None,
            state: CharacterState::OnGround,
            gait: Gait::Still,
            crouched: false,
            move_vec: Vec3::ZERO,
            direction: Vec3::Z,
            facing_target: Vec3::Z,
            omega: 0.0,
            sprint: false,
            ramp: Vec3::ZERO,
            start_state: 0,
            start_time: 0.0,
            last_fast: None,
            streak_start: 0.0,
            fast_sprinting: false,
            skid: None,
            minded: false,
            looks: Vec3::ZERO,
            told: false,
            led: Vec3::ZERO,
            posts: Vec::new(),
            air_time: -1.0,
            airborne: false,
            clock: 0.0,
            sprint_stamp: 0.0,
            body_ground: None,
            stood_on_body: false,
            stepped_from: spawn_pos,
            aim_on: false,
            aim_hold: false,
            air_state: 0,
            air_previous: 0,
            flag_41a: false,
            word_1cc: i32::MAX,
            float_1d0: 0.0,
        }
    }

    /// `FUN_00426AC0`, the actor's vtable slot `+0x1C` (`PlayerController` constructor `0x4255C0`, vtable `0xBA8D90`):
    /// puts the actor's air bookkeeping back to the ground. `physics_on` is what `FUN_004301A0` returned: true after
    /// it switched the phantom physics on, false when the actor's byte `+0x130` was already set (the engine's
    /// `HavokGame::phantom_physics_on` returns `Ok` in both cases, so its result does not carry this bit): false returns
    /// false and changes nothing. Otherwise `air_state` and `air_previous` go to 0, `limit` (the float at `+0x28` of the object
    /// at `PA+0x2DC`) to `f32::MAX` (`[0xBEA9AC]`, `0x7F7FFFFF`); a controller that was airborne (`PA+0x178`) lands first
    /// (`FUN_0042AD40`, which takes the actor and derives the fall itself; `Mercs2Game::land` takes `(world, height)`, so a
    /// caller derives that height as `0x42AD40` does; `land` is called with the controller before the flags below clear);
    /// then `airborne`, `flag_41a` clear, `word_1cc` becomes `i32::MAX`, `float_1d0` 0, and the result is true.
    pub fn reset_air(&mut self, physics_on: bool, limit: &mut f32, land: impl FnOnce(&mut Self)) -> bool {
        if !physics_on {
            return false;
        }
        self.air_previous = 0;
        self.air_state = 0;
        *limit = f32::MAX;
        if self.airborne {
            land(self);
        }
        self.airborne = false;
        self.flag_41a = false;
        self.word_1cc = i32::MAX;
        self.float_1d0 = 0.0;
        true
    }

    /// What the character pass against the moving bodies (`0x429A90`) needs of the last [`Self::update`]: whether
    /// the character stood on the ground, and whether that ground was a moving body.
    pub fn standing(&self) -> (bool, bool) {
        (self.state == CharacterState::OnGround, self.stood_on_body)
    }

    /// Where the last update started from: the entity's `Transform` then. A script's placement or a seat exit
    /// since the pass before moved it there without a walk.
    pub fn stepped_from(&self) -> Vec3 {
        self.stepped_from
    }

    /// The character pass's result, after [`Self::update`]: the position and the velocity the contacts left, and
    /// whether a moving body carries the character, which is ground for the next frame.
    pub fn moved(&mut self, world: &mut World, pos: Vec3, velocity: Vec3, carried: bool) {
        self.place(world, pos);
        // On a body as on the ground: no velocity of its own up or down.
        self.velocity = if carried { Vec3::new(velocity.x, 0.0, velocity.z) } else { velocity };
        self.body_ground = carried.then_some(pos.y - self.foot);
    }

    /// Activate the actor with the hero template's `_HumanPhysics` record (`HumanPhysics::Activate`):
    /// the sprint stamp is set to now (`0x4262FB`).
    pub fn activate(&mut self, physics: HumanPhysics) {
        self.physics = Some(physics);
        self.sprint_stamp = self.clock;
    }

    /// The hero template's `_HumanPhysics` record.
    pub fn physics(&self) -> &HumanPhysics {
        self.physics.as_ref().expect("PlayerController: the hero's _HumanPhysics record was never activated")
    }

    /// `PA+0x17C`: seconds since the character left support, −1 while supported.
    pub fn air_time(&self) -> f32 {
        self.air_time
    }

    /// The actor's heading vector `+0x160`, which the move leaves equal to its move vector `+0x140` (`0x42AAE6`..`0x42AAFA`);
    /// the turn limit the exe puts on both before that is not modelled here.
    pub fn heading(&self) -> Vec3 {
        self.move_vec
    }

    /// The facing target, the actor's `+0x14C`: the unit direction the body turns to (`0x426EC1`).
    pub fn facing_target(&self) -> Vec3 {
        self.facing_target
    }

    /// `PA+0x184`: the start ramp's state (`start_ramp`, `FUN_00427DD0`): 0 idle, 1 starting, 2 moving, 3
    /// stopping. The soldier node reads it (`0x73D13E`: 1 holds the node stationary).
    pub fn start_state(&self) -> u32 {
        u32::from(self.start_state)
    }

    /// The mapper's jump gate (`0x69D50C`–`0x69D53A`): `max(JumpGraceSeconds − 0.25, 0)` (`[0xDFD6B0]`)
    /// above the air time — supported, or within that grace of leaving support.
    pub fn may_jump(&self) -> bool {
        (self.physics().jump_grace_seconds - 0.25).max(0.0) > self.air_time
    }

    /// `FUN_004270E0`: one aim record of the mapper (record kind at `+4`) against the human's `RtHuman` row (`None` when
    /// the pool has no row for the human). Kind 0 turns the mode on (`PA+0x19D`) and sets bit 0 of the row's flag word
    /// `+0x3E`, unless it is on; kind 1 turns it off and clears bit 0, kind 2 clears bit 1 (the mode stays on), both only
    /// while it is on; kind 3 sets `PA+0x1B0` while it is on and bit 1 of the flag word is set. Other kinds change nothing.
    pub fn aim_record(&mut self, kind: u32, row: Option<&mut RtHuman>) {
        let Some(row) = row else { return };
        match kind {
            0 if !self.aim_on => {
                row.flags_3e |= 1;
                self.aim_on = true;
            }
            1 if self.aim_on => {
                row.flags_3e &= 0xFFFE;
                self.aim_on = false;
            }
            2 if self.aim_on => row.flags_3e &= 0xFFFD,
            3 if self.aim_on && row.flags_3e & 2 != 0 => self.aim_hold = true,
            _ => {}
        }
    }

    /// The maximum speed (`PA+0x258`): the larger of the run and sprint speeds, the ground state's
    /// walk speed (`0x425FDD`–`0x426010`).
    fn max_speed(&self) -> f32 {
        let p = self.physics();
        p.upright_run_speed.max(p.upright_sprint_speed)
    }

    /// `FUN_00427B80`: the gait and speed fraction for a move of length `m`.
    fn gait_of(&self, m: f32) -> (Gait, f32) {
        let p = self.physics();
        let (s, t) = speed_fractions(p.upright_walk_speed, p.upright_jog_speed, p.upright_run_speed, p.upright_sprint_speed, self.max_speed());
        let m = m.abs();
        let crouch = self.physics().crouch_walk_speed / self.max_speed();
        if t[0].is_nan() || t[0] >= m {
            return (Gait::Still, 0.0);
        }
        if self.crouched {
            return (Gait::Walk, crouch);
        }
        if self.sprint && s[3] > s[2] {
            return (Gait::Sprint, s[2] + (s[3] - s[2]) * self.ramp.dot(self.move_vec).max(0.0));
        }
        if t[1] > m {
            (Gait::Walk, s[0])
        } else if t[2] > m {
            (Gait::Jog, s[1])
        } else {
            (Gait::Run, s[2])
        }
    }

    /// `FUN_0042B9C0`: the sprint flag stays only while the move is long enough (or the ramp still
    /// runs), more than a second has passed since the sprint stamp, and the character's RTHuman record
    /// holds stance bits 0 (`0x42BAAE..0x42BABC`: no record clears it too); the ramp vector follows the
    /// move while sprinting, else falls to zero.
    fn sprint_gate(&mut self, gait: Gait, dt: f32, stance: Option<Stance>) {
        let keep = (self.move_vec.length_squared() > SPRINT_MOVE_SQUARED || self.ramp.length() > EPSILON)
            && self.clock - self.sprint_stamp > SPRINT_DELAY
            && stance == Some(Stance::Neutral);
        if !keep {
            self.sprint = false;
        }
        self.ramp = if gait == Gait::Sprint && keep {
            smooth_vec3(self.ramp, self.move_vec, RAMP_KEEP, dt)
        } else {
            smooth_vec3(self.ramp, Vec3::ZERO, RAMP_DROP, dt)
        };
    }

    /// `FUN_00427DD0`: the start ramp. Idle → starting on a speed; starting → moving after 0.06 s, or
    /// idle on none; moving → stopping on none; stopping → moving on a speed, or idle after 0.25 s.
    /// While starting the speed is scaled by `(t / 0.06)²`. Someone with an `Ai` record has none (`0x427DDD`).
    fn start_ramp(&mut self, speed: f32, dt: f32) -> f32 {
        if self.minded {
            return speed;
        }
        let moving = speed > 0.0;
        let next = match self.start_state {
            0 if moving => 1,
            1 if !moving => 0,
            1 if self.start_time > START_TIME => 2,
            2 if !moving => 3,
            3 if moving => 2,
            3 if self.start_time > STOP_HOLD => 0,
            s => s,
        };
        if next != self.start_state {
            self.start_state = next;
            self.start_time = 0.0;
        }
        let mut out = speed;
        if self.start_state == 1 {
            let k = (self.start_time / START_TIME).clamp(0.0, 1.0);
            out = k * k * speed;
        }
        self.start_time += dt;
        out
    }

    /// `0x42A70A`, in `FUN_0042A2F0`: the move of someone with an `Ai` record follows the one his mind wants, in m/s. So
    /// he walks off before he runs, as the gait goes by its length. The exe takes the heading from its sine table's 8192
    /// steps; this does not.
    fn lead(&self, want: Vec3, dt: f32) -> Vec3 {
        let max = self.max_speed();
        if max <= EPSILON {
            return Vec3::ZERO;
        }
        let (to, from) = (want * max, self.led * max);
        let (fast, was) = (to.length(), from.length());
        let heading = |v: Vec3| v.x.atan2(v.z);
        let back = fast > EPSILON && was > LEAD_BACK_ABOVE && to.dot(from) / (fast * was) < LEAD_BACK;
        let (speed, way) = if back {
            ((was - LEAD_DOWN * dt).max(0.0), heading(from))
        } else {
            let speed = if fast < was { (was - LEAD_DOWN * dt).max(fast) } else { (was + LEAD_UP * dt).min(fast) };
            let way = if fast <= EPSILON {
                heading(from)
            } else if was > LEAD_TURNS_ABOVE {
                let turn = (heading(to) - heading(from) + PI).rem_euclid(TAU) - PI;
                heading(from) + turn.clamp(-LEAD_TURN * dt, LEAD_TURN * dt)
            } else {
                heading(to)
            };
            (speed, way)
        };
        Vec3::new(way.sin(), 0.0, way.cos()) * (speed / max)
    }

    /// `FUN_0042B3E0`: the run-stop skid. Each frame at run speed or faster stamps the last fast frame
    /// (and a new streak's start). Let go after a streak longer than 0.25 s, the speed stays the run fraction (the
    /// sprint fraction if sprinting then) for 0.05 s (`0x42B5CC` before the test `0x42B5D2`), then the skid returns
    /// `(1 − p)` of it as `p` runs to 1 over 0.25 s, along the last direction. Any speed ends it.
    fn skid(&mut self, speed: f32, run: f32, sprint: f32, dt: f32, stance: Option<Stance>) -> f32 {
        let neutral = stance == Some(Stance::Neutral);
        if !neutral {
            self.skid = None;
        }
        if let Some(s) = self.skid.as_mut() {
            if speed > 0.0 {
                self.skid = None;
                self.posts.push(EVENT_RUN_STOP_LEFT);
                return speed;
            }
            s.progress += 1.0 / (s.duration + EPSILON) * dt;
            if s.progress >= 1.0 {
                self.skid = None;
                return 0.0;
            }
            return (1.0 - s.progress) * s.speed;
        }
        if speed == 0.0 && neutral {
            if let Some(last) = self.last_fast {
                let since = self.clock - last;
                let streak = (self.clock - self.streak_start) - since;
                if SKID_WINDOW > since && streak > SKID_STREAK {
                    let v = if self.fast_sprinting { sprint } else { run };
                    if since >= SKID_DELAY {
                        self.skid = Some(Skid { progress: 0.0, duration: if self.minded { SKID_TIME_AI } else { SKID_TIME }, speed: v });
                        self.posts.push(EVENT_RUN_STOP);
                    }
                    return v;
                }
            }
            return speed;
        }
        if speed > run - EPSILON {
            let since = self.last_fast.map_or(f64::INFINITY, |last| self.clock - last);
            if since > (dt + EPSILON) as f64 {
                self.streak_start = self.clock;
            }
            self.last_fast = Some(self.clock);
            self.fast_sprinting = self.sprint;
        }
        speed
    }

    /// `FUN_00429F00`: the body facing. No turn when the facing is within the done angle of the target,
    /// or standing still in the neutral stance. Otherwise the angular velocity (zeroed when the
    /// remaining angle changes sign) gains `a·dt` toward the target — 50 rad/s², 10 while the start ramp
    /// rises, 10000 in the aim stance — up to `MaxRotationSpeed` (0.8 rad/s in the air), and the facing
    /// steps by it without passing the target, on the sine table's 8192 steps.
    fn turn(&mut self, dt: f32, stance: Option<Stance>) {
        let current = Vec3::new(self.yaw.sin(), 0.0, self.yaw.cos());
        let target = self.facing_target;
        let done = target.dot(current) > TURN_DONE;
        if done || (!self.told && self.gait == Gait::Still && stance == Some(Stance::Neutral)) {
            self.told &= !done;
            self.omega = 0.0;
            return;
        }
        // `0x42A007`: with an `Ai` record neither his stance nor the start ramp counts
        let a = if self.minded {
            TURN_ACCELERATION
        } else if stance == Some(Stance::Aim) {
            TURN_ACCELERATION_AIM
        } else if self.start_state == 1 {
            TURN_ACCELERATION_STARTING
        } else {
            TURN_ACCELERATION
        };
        let delta = wrap(heading(target) - self.yaw);
        if delta * self.omega < 0.0 {
            self.omega = 0.0;
        }
        let cap = if self.state == CharacterState::InAir { TURN_CAP_IN_AIR } else { self.physics().max_rotation_speed.to_radians() };
        let sign = if 0.0 > delta { -1.0 } else { 1.0 };
        self.omega = (self.omega + sign * a * dt).clamp(-cap, cap);
        let step = if (self.omega * dt).abs() > delta.abs() { delta } else { self.omega * dt };
        let index = (wrap(self.yaw + step) * FACING_STEPS / TAU + 0.5) as i32;
        self.yaw = wrap((index & 0x1FFF) as f32 * TAU / FACING_STEPS);
    }

    /// The character's stance: a view of its RTHuman record's `+0x3C` bits 0–1 (the one place it is held); `None` without
    /// an entity or a record. Bits 1 or 3 are an error ([`Stance::of_bits`]).
    pub fn stance(&self, world: &World) -> Result<Option<Stance>, String> {
        match self.entity.and_then(|e| world.get::<&RtHuman>(e).ok()) {
            Some(rt) => Stance::of_bits(rt.flags_3c).map(Some),
            None => Ok(None),
        }
    }

    /// Kind 3 of `FUN_00426D90` (`0x426F06..0x426F51`): with an RTHuman record, its `+0x3C` bits 0–1 take the posted stance
    /// (`(+0x3C & 0xFFFC) | (rec+0x14 & 3)`); then, when the HumanStateMachine's action is AimedScan on or off (`0x53AC2C09`,
    /// `0x3A054530`), the setter `0x68CC00(stance, Idle)`, which is not ported (stream anim): one line, and the update goes
    /// on as if it did nothing. Answers the setter call it reached, `(stance, action)`. Gated by gate A13 (the exe's
    /// `0x426D90` on the captured heroes' actors).
    fn post_stance(&mut self, world: &mut World, stance: Stance) -> Option<(u32, u32)> {
        let e = self.entity?;
        if let Ok(mut rt) = world.get::<&mut RtHuman>(e) {
            rt.flags_3c = (rt.flags_3c & 0xFFFC) | stance.bits();
        }
        let hs = world.get::<&HumanState>(e).ok()?;
        if hs.action == 0x53AC_2C09 || hs.action == 0x3A05_4530 {
            println!(
                "[unported] 0x00426F48 the HumanStateMachine setter 0x68CC00(0x{:08X}, Idle) for the action 0x{:08X} (stream anim); kind 3 goes on",
                hs.stance, hs.action
            );
            return Some((hs.stance, SETTER_ACTION));
        }
        None
    }

    /// Put the character at `pos`: its entity's `Transform`, which the next [`update`](Self::update)
    /// starts from.
    pub fn place(&mut self, world: &mut World, pos: Vec3) {
        self.pos = pos;
        if let Some(mut t) = self.entity.and_then(|e| world.get::<&mut Transform>(e).ok()) {
            t.translation = pos;
        }
    }

    /// Advance one frame of `dt` seconds (see the module docs for the order). Mutates the entity's
    /// `Transform` + `AnimState` in `world`.
    pub fn update(&mut self, world: &mut World, input: LocomotionInput, q: &dyn LocomotionQuery, dt: f32) {
        if let Some(s) = input.stance {
            self.post_stance(world, s);
        }
        let stance = self.stance(world).unwrap_or_else(|e| panic!("[player] {e}"));
        self.advance(world, stance, input, q, dt);
        self.pick_clip(world);
    }

    /// One frame of a human whose mind posts to its body (`0x4BDEE0`, read at `0x426D90` as the mapper's records are): the
    /// same step as [`update`](Self::update), its clip its animation controller's.
    pub fn advance_posted(&mut self, world: &mut World, input: LocomotionInput, q: &dyn LocomotionQuery, dt: f32) {
        if let Some(s) = input.stance {
            self.post_stance(world, s);
        }
        let stance = self.stance(world).unwrap_or_else(|e| {
            println!("[humans] {e}; the step goes on without a stance");
            None
        });
        self.advance(world, stance, input, q, dt);
    }

    /// One frame of a human nothing posts to: the same character step (`FUN_00428C70` runs it for every human
    /// on foot, the player's or not) with no move, no jump and its facing kept. It stands on the ground under
    /// it, or falls to it. Its clip is its animation controller's. STAND-IN: what an AI agent posts to its
    /// body is not ported, so nothing here moves it along the ground.
    pub fn advance_unposted(&mut self, world: &mut World, q: &dyn LocomotionQuery, dt: f32) {
        if let Some(t) = self.entity.and_then(|e| world.get::<&Transform>(e).ok()) {
            let facing = t.rotation * Vec3::Z;
            let flat = Vec3::new(facing.x, 0.0, facing.z);
            if flat != Vec3::ZERO {
                self.facing_target = flat.normalize();
            }
        }
        self.advance(world, None, LocomotionInput::default(), q, dt);
    }

    /// The character step of [`update`](Self::update), in `stance`: everything but the records that set the
    /// stance and the choice of clip.
    fn advance(&mut self, world: &mut World, stance: Option<Stance>, input: LocomotionInput, q: &dyn LocomotionQuery, dt: f32) {
        let physics = *self.physics();
        self.clock += dt as f64;

        // The entity's `Transform` is where the character is: whatever moved or turned it since the
        // last frame (a script's `Object.SetPosition` / `Object.SetYaw`, a seat exit) moved the
        // character, so the frame starts from it.
        if let Some(t) = self.entity.and_then(|e| world.get::<&Transform>(e).ok()) {
            self.pos = t.translation;
            let facing = t.rotation * Vec3::Z;
            if facing.x != 0.0 || facing.z != 0.0 {
                self.yaw = facing.x.atan2(facing.z);
            }
        }

        self.stepped_from = self.pos;

        // --- Swim classification: feet depth below the water surface drives the OnLand→Submerged FSM. ---
        let feet_y = self.pos.y - self.foot;
        let depth = match q.water_column(self.pos.x, self.pos.z) {
            Some(c) => c.surface_height - feet_y,
            None => -1.0, // dry: the FSM's "above water" sentinel
        };
        self.swim = SwimConfig::default().advance(self.swim, depth);
        let swimming = self.swim.is_swimming();

        // --- 1. The mapper's records. ---
        self.move_vec = Vec3::new(input.move_dir.x, 0.0, input.move_dir.z).clamp_length_max(1.0);
        if input.sprint {
            self.sprint = true;
        }
        let aim = Vec3::new(input.aim.x, 0.0, input.aim.z);
        if stance == Some(Stance::Aim) && aim.length_squared() > EPSILON * EPSILON {
            self.facing_target = aim.normalize();
            self.told = false;
        } else if self.move_vec.length_squared() > FACING_MOVE_SQUARED {
            self.facing_target = self.move_vec.normalize();
            self.told = false;
        } else if self.minded && input.aim != self.looks && aim.length_squared() > EPSILON * EPSILON {
            // `0x429FF2`: one with an `Ai` record turns to where he was told to look, whatever his stance; here to a new
            // order only, for the way he walks has taken the place of an older one, and the way he faced when he came into
            // the world is not in `facing_target`
            self.facing_target = aim.normalize();
            self.told = true;
        }
        self.looks = input.aim;
        // The capsule mode follows the posture only on the ground (`FUN_00426850`, `PA+0x170 == 0`).
        if self.state == CharacterState::OnGround && !swimming {
            self.crouched = input.crouch;
        }

        // --- 2.–4. Direction, gait, sprint, start ramp, skid. ---
        self.posts.clear();
        if self.minded {
            self.move_vec = self.lead(self.move_vec, dt);
            self.led = self.move_vec;
        }
        if self.move_vec.length() > EPSILON {
            self.direction = self.move_vec.normalize();
        }
        let (gait, fraction) = self.gait_of(self.move_vec.length());
        self.gait = gait;
        self.sprint_gate(gait, dt, stance);
        let fraction = self.start_ramp(fraction, dt);
        let (s, _) = speed_fractions(physics.upright_walk_speed, physics.upright_jog_speed, physics.upright_run_speed, physics.upright_sprint_speed, self.max_speed());
        let fraction = self.skid(fraction, s[2], s[3], dt, stance);

        // --- 5. The character state machine. ---
        let height = if self.crouched { physics.proxy_capsule_crouch_height } else { physics.proxy_capsule_height };
        let feet = Vec3::new(self.pos.x, self.pos.y - self.foot, self.pos.z);
        // `f32::max` takes the other side of a NaN, so "no ground" is one.
        self.stood_on_body = false;
        let body_ground = self.body_ground.take().unwrap_or(f32::NAN);
        let under = |feet: Vec3| Some(q.ground_height(feet, physics.proxy_capsule_radius, LAND_PROBE).unwrap_or(f32::NAN).max(body_ground)).filter(|g| !g.is_nan());
        let ground = under(feet).map(|g| g + self.foot);
        let standing = self.state == CharacterState::OnGround;
        let supported = !swimming
            && self.velocity.y <= 0.0
            && ground.is_some_and(|gy| self.pos.y <= gy + 1e-3 || (standing && self.pos.y - gy <= STEP));
        let mut v = self.velocity;
        if swimming {
            // The swim stand-in: an eased planar speed and buoyancy to the waterline.
            let target = if self.move_vec != Vec3::ZERO { SWIM_SPEED } else { 0.0 };
            let speed = Vec3::new(v.x, 0.0, v.z).length();
            let rate = if target > speed { SWIM_ACCEL } else { SWIM_DECEL };
            let speed = speed + (target - speed).clamp(-rate * dt, rate * dt);
            v = self.direction * speed;
            self.state = CharacterState::Swimming;
        } else {
            let gravity = physics.gravity;
            match self.state {
                CharacterState::OnGround => {
                    if input.jump {
                        self.state = CharacterState::Jumping { impulse: false };
                    } else if !supported {
                        v.y = 0.0;
                        self.state = CharacterState::InAir;
                    } else {
                        let desired = self.direction * fraction * self.max_speed();
                        v = movement(v, desired, GROUND_GAIN, GROUND_ACCELERATION * dt);
                    }
                }
                CharacterState::Jumping { impulse: false } => {
                    let up = (2.0 * gravity * physics.jump_height.abs()).sqrt();
                    if up > v.y {
                        v.y += up - v.y;
                    }
                    self.state = CharacterState::Jumping { impulse: true };
                }
                CharacterState::Jumping { impulse: true } => self.state = CharacterState::InAir,
                // Out of the water: to the ground or the air.
                CharacterState::Swimming => self.state = if supported { CharacterState::OnGround } else { CharacterState::InAir },
                CharacterState::InAir => {
                    if supported {
                        self.state = CharacterState::OnGround;
                    } else if input.jump {
                        self.state = CharacterState::Jumping { impulse: false };
                    } else {
                        let desired = self.direction * fraction * physics.max_air_speed;
                        let vy = v.y;
                        v = movement(v, desired, AIR_GAIN, AIR_ACCELERATION * dt);
                        v.y = vy - gravity * dt;
                    }
                }
            }
        }

        // Integrate: collide-and-slide in the plane, then the vertical axis onto the ground.
        let horizontal = Vec3::new(v.x, 0.0, v.z) * dt;
        if horizontal.length_squared() > 0.0 {
            self.pos = q.move_character(self.pos, horizontal, physics.proxy_capsule_radius, height, STEP);
        }
        if swimming {
            if let Some(c) = q.water_column(self.pos.x, self.pos.z) {
                let target_y = c.surface_height - SWIM_WATERLINE + self.foot;
                self.pos.y += (target_y - self.pos.y).clamp(-BUOYANCY_RATE * dt, BUOYANCY_RATE * dt);
            }
            v.y = 0.0;
        } else {
            self.pos.y += v.y * dt;
            let feet = Vec3::new(self.pos.x, self.pos.y - self.foot, self.pos.z);
            if let Some(g) = under(feet) {
                let gy = g + self.foot;
                let stick = self.state == CharacterState::OnGround && self.pos.y - gy <= STEP;
                if v.y <= 0.0 && (self.pos.y <= gy || stick) {
                    self.pos.y = gy;
                    v.y = 0.0;
                    self.stood_on_body = g == body_ground;
                }
            }
        }
        self.velocity = v;

        // --- 6. Air time and facing. ---
        let airborne = matches!(self.state, CharacterState::Jumping { .. } | CharacterState::InAir);
        if airborne != self.airborne {
            self.air_time = if airborne { 0.0 } else { -1.0 };
        }
        self.airborne = airborne;
        if airborne {
            self.air_time += dt;
        }
        self.turn(dt, stance);

        if let Some(mut t) = self.entity.and_then(|e| world.get::<&mut Transform>(e).ok()) {
            t.translation = self.pos;
            t.rotation = Quat::from_rotation_y(self.yaw);
        }
    }

    /// The avatar's clip after a step.
    fn pick_clip(&mut self, world: &mut World) {
        let Some(e) = self.entity else { return };
        let clips = self.clips.expect("PlayerController::update: the avatar's locomotion clips were never resolved");
        let swimming = self.swim.is_swimming();
        // The clip: idle standing, else the walk or the run clip, whichever's root speed is nearer the
        // speed (the gait → clip mapping is not read), with playback following the speed.
        let speed = Vec3::new(self.velocity.x, 0.0, self.velocity.z).length();
        if let Ok(mut a) = world.get::<&mut AnimState>(e) {
            let (want, clip_speed) = if swimming && self.swim_clip != 0 {
                (self.swim_clip, 0.0)
            } else if self.gait == Gait::Still && self.skid.is_none() {
                (clips.idle, 0.0)
            } else if (speed - self.run_clip_speed).abs() < (speed - self.walk_clip_speed).abs() {
                (clips.run, self.run_clip_speed)
            } else {
                (clips.walk, self.walk_clip_speed)
            };
            if a.clip != want {
                a.prev_clip = a.clip;
                a.prev_time = a.time;
                a.blend = 0.0;
                a.time = if a.clip == clips.walk && want == clips.run {
                    a.time / self.dur_walk * self.dur_run
                } else if a.clip == clips.run && want == clips.walk {
                    a.time / self.dur_run * self.dur_walk
                } else {
                    0.0
                };
                a.clip = want;
            }
            a.speed = if clip_speed > 0.0 { (speed / clip_speed).clamp(FOOT_SYNC.0, FOOT_SYNC.1) } else { 1.0 };
        }
    }
}

/// The floor under which the speed fractions take no reciprocal (`FUN_0042BB50`, `0x42BB60`: the constant at
/// `0x00B977F8`, bits `0x38D1B717`, about 1e-4).
const SPEED_FRACTION_FLOOR: f32 = f32::from_bits(0x38D1_B717);

/// `FUN_0042BB50`: the speed fractions `s0..s3` (walk, jog, run, sprint, each times the reciprocal of `max`;
/// the reciprocal is 0 when `max` is not above [`SPEED_FRACTION_FLOOR`]; the sprint is −1 when it is not faster
/// than the run) and the thresholds at their midpoints (the third is `f32::MAX` when the sprint is not above the
/// run). `max` is the exe's stored `+0x258`, which the caller passes in.
fn speed_fractions(walk: f32, jog: f32, run: f32, sprint: f32, max: f32) -> ([f32; 4], [f32; 4]) {
    let inv = if max > SPEED_FRACTION_FLOOR { 1.0 / max } else { 0.0 };
    let sprint = if sprint > run { sprint * inv } else { -1.0 };
    let s = [walk * inv, jog * inv, run * inv, sprint];
    let last = if s[3] > s[2] { (s[2] + s[3]) * 0.5 } else { f32::MAX };
    (s, [s[0] * 0.5, (s[1] + s[0]) * 0.5, (s[2] + s[1]) * 0.5, last])
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_core::physics_query::{ClosestPoint, PhysicsQuery, RayHit};

    /// `0x42ADB0` and `0x42B180`: a jump runs JumpInAir, (InAir or Falling below -12 m/s), then OnGround or MovingOnGround.
    #[test]
    fn the_air_state_posts_the_exes_events() {
        let (mut prev, mut got) = (0u8, vec![]);
        for (state, vy, along) in [
            (CharacterState::OnGround, 0.0, 0.0),
            (CharacterState::Jumping { impulse: true }, 5.0, 0.0),
            (CharacterState::InAir, 3.0, 0.0),
            (CharacterState::InAir, -13.0, 0.0),
            (CharacterState::OnGround, 0.0, 3.0),
        ] {
            let cur = air_state(state, vy, prev);
            got.extend(air_event(cur, prev, along));
            prev = cur;
        }
        assert_eq!(got, [EVENT_JUMP_IN_AIR, EVENT_IN_AIR, EVENT_FALLING, EVENT_MOVING_ON_GROUND]);
        assert_eq!(air_event(0, 2, 2.5), Some(EVENT_ON_GROUND), "not above 2.5");
        assert_eq!(air_state(CharacterState::Swimming, 0.0, 2), 2, "the swim keeps the state");
    }

    use mercs2_core::WaterColumn;

    const STEP_DT: f32 = 1.0 / 60.0;

    /// A synthetic world for the controller: an optional flat floor and an optional flat water surface.
    struct TestWorld {
        floor: Option<f32>,
        water: Option<f32>,
    }

    impl PhysicsQuery for TestWorld {
        fn raycast(&self, _o: Vec3, _d: Vec3, _m: f32) -> Option<RayHit> {
            None
        }
        fn closest_point(&self, _p: Vec3, _m: f32) -> Option<ClosestPoint> {
            None
        }
        fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
            pos + Vec3::new(delta.x, 0.0, delta.z)
        }
    }

    impl LocomotionQuery for TestWorld {
        fn ground_height(&self, _feet: Vec3, _r: f32, _probe: f32) -> Option<f32> {
            self.floor
        }
        fn water_column(&self, _x: f32, _z: f32) -> Option<WaterColumn> {
            self.water.map(|surface_height| WaterColumn { surface_height })
        }
    }

    fn open_air() -> TestWorld {
        TestWorld { floor: None, water: None }
    }
    fn flat_floor(y: f32) -> TestWorld {
        TestWorld { floor: Some(y), water: None }
    }
    fn deep_water(surface: f32) -> TestWorld {
        TestWorld { floor: None, water: Some(surface) }
    }

    /// Mattias's `_HumanPhysics` record as the retail WAD holds it (`mercs2_probe we-template mattias
    /// --class _HumanPhysics`).
    fn mattias() -> HumanPhysics {
        HumanPhysics {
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
        }
    }

    /// Synthetic clip hashes standing in for a resolved locomotion set.
    const CLIPS: LocomotionClips = LocomotionClips { idle: 0x1D1E, walk: 0x3A1C, run: 0x2B2B };

    /// The hero's entity: its transform, animation state and the RTHuman record its activation's idx42 writes.
    fn spawn_player(world: &mut World, pos: Vec3) -> Entity {
        world.spawn((Transform::from_translation(pos), AnimState::playing(CLIPS.idle), RtHuman::at_creation(None, false)))
    }

    /// A controller at `pos` driving `e`, with Mattias's record and the synthetic clips (walk clip
    /// root speed 1.6 m/s, run clip 5.0 m/s).
    fn controller(pos: Vec3, e: Entity) -> PlayerController {
        let mut p = PlayerController::new(pos);
        p.entity = Some(e);
        p.clips = Some(CLIPS);
        p.walk_clip_speed = 1.6;
        p.run_clip_speed = 5.0;
        p.activate(mattias());
        p
    }

    fn walk(dir: Vec3) -> LocomotionInput {
        LocomotionInput { move_dir: dir, ..LocomotionInput::default() }
    }

    fn horizontal_speed(p: &PlayerController) -> f32 {
        Vec3::new(p.velocity.x, 0.0, p.velocity.z).length()
    }

    /// The gait by the move's length against Mattias's speeds (thresholds 0.075 / 0.30 / 0.50):
    /// a full move runs at 5.5 m/s, the Walk key's 0.4 jogs at 4.5, a 0.25 move walks at 1.5.
    #[test]
    fn the_gait_follows_the_moves_length() {
        let mut world = World::new();
        let q = flat_floor(0.0);
        for (m, gait, speed) in [(1.0, Gait::Run, 5.5), (0.4, Gait::Jog, 4.5), (0.25, Gait::Walk, 1.5), (0.05, Gait::Still, 0.0)] {
            let e = spawn_player(&mut world, Vec3::ZERO);
            let mut p = controller(Vec3::ZERO, e);
            for _ in 0..60 {
                p.update(&mut world, walk(Vec3::Z * m), &q, STEP_DT);
            }
            assert_eq!(p.gait, gait, "move {m}");
            assert!((horizontal_speed(&p) - speed).abs() < 1e-3, "move {m}: {} m/s", horizontal_speed(&p));
        }
    }

    /// The start ramp holds the first frame at 0 and scales by (t / 0.06)²; the ground blend then
    /// steps at most 200·dt (3.33 m/s at 60 Hz).
    #[test]
    fn the_start_ramp_and_the_ground_blend() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(0.0);
        p.update(&mut world, walk(Vec3::Z), &q, STEP_DT);
        assert_eq!(horizontal_speed(&p), 0.0, "the first frame of the ramp is still");
        p.update(&mut world, walk(Vec3::Z), &q, STEP_DT);
        // (1/60 / 0.06)² · 5.5 m/s desired, under the clamp: 0.95 of it.
        let k = (STEP_DT / START_TIME).powi(2);
        assert!((horizontal_speed(&p) - 0.95 * 5.5 * k).abs() < 1e-4, "{}", horizontal_speed(&p));
        for _ in 0..3 {
            p.update(&mut world, walk(Vec3::Z), &q, STEP_DT);
        }
        let before = horizontal_speed(&p);
        p.update(&mut world, walk(Vec3::Z), &q, STEP_DT);
        assert!(horizontal_speed(&p) - before <= 200.0 * STEP_DT + 1e-4);
    }

    /// The sprint flag needs a second since activation, then lifts the speed from the run toward the
    /// sprint as the ramp vector follows the move; once set it holds without the request while the
    /// move stays long, and stopping clears it. (A request the gate refuses still makes that frame's
    /// gait the sprint, read before the gate: at the run speed, for the ramp stays at zero.)
    #[test]
    fn sprint_ramps_from_run_to_sprint() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(0.0);
        let sprint = LocomotionInput { move_dir: Vec3::Z, sprint: true, ..LocomotionInput::default() };
        for _ in 0..30 {
            p.update(&mut world, sprint, &q, STEP_DT);
        }
        assert!((horizontal_speed(&p) - 5.5).abs() < 1e-3, "within a second of activation: the run, {}", horizontal_speed(&p));
        assert!(!p.sprint, "the gate cleared the flag");
        for _ in 0..180 {
            p.update(&mut world, sprint, &q, STEP_DT);
        }
        assert_eq!(p.gait, Gait::Sprint);
        assert!(horizontal_speed(&p) > 9.9, "{}", horizontal_speed(&p));
        for _ in 0..30 {
            p.update(&mut world, walk(Vec3::Z), &q, STEP_DT);
        }
        assert_eq!(p.gait, Gait::Sprint, "the flag holds without the request");
        for _ in 0..30 {
            p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
        }
        p.update(&mut world, walk(Vec3::Z), &q, STEP_DT);
        assert_ne!(p.gait, Gait::Sprint, "stopping cleared it");
    }

    /// The aim stance shuts the sprint gate.
    #[test]
    fn the_aim_stance_blocks_sprint() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(0.0);
        let aiming = LocomotionInput { move_dir: Vec3::Z, sprint: true, stance: Some(Stance::Aim), aim: Vec3::X, ..LocomotionInput::default() };
        for _ in 0..120 {
            p.update(&mut world, aiming, &q, STEP_DT);
        }
        assert!(!p.sprint);
        assert!((horizontal_speed(&p) - 5.5).abs() < 1e-3, "{}", horizontal_speed(&p));
    }

    /// The stance is a view of RTHuman `+0x3C` bits 0–1: kind 3 writes them and keeps the word's other bits
    /// (`0x426F1E..0x426F2A`), the view reads them back; a character without the record holds no stance, and its sprint gate
    /// shuts (`0x42BAB6`). Negative control: the word's bits 1 or 3 alone are no stance the mapper posts.
    #[test]
    fn the_stance_is_a_view_of_the_rthuman_bits() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        world.get::<&mut RtHuman>(e).unwrap().flags_3c = 0x8021;
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(0.0);
        assert!(p.stance(&world).is_err(), "bits 1: no stance the mapper posts");
        p.update(&mut world, LocomotionInput { stance: Some(Stance::Aim), ..LocomotionInput::default() }, &q, STEP_DT);
        assert_eq!(world.get::<&RtHuman>(e).unwrap().flags_3c, 0x8022);
        assert_eq!(p.stance(&world), Ok(Some(Stance::Aim)));
        p.update(&mut world, LocomotionInput { stance: Some(Stance::Neutral), ..LocomotionInput::default() }, &q, STEP_DT);
        assert_eq!(world.get::<&RtHuman>(e).unwrap().flags_3c, 0x8020);
        assert_eq!(p.stance(&world), Ok(Some(Stance::Neutral)));

        let bare = world.spawn((Transform::from_translation(Vec3::ZERO), AnimState::playing(CLIPS.idle)));
        let mut p = controller(Vec3::ZERO, bare);
        assert_eq!(p.stance(&world), Ok(None));
        for _ in 0..120 {
            p.update(&mut world, LocomotionInput { move_dir: Vec3::Z, sprint: true, ..LocomotionInput::default() }, &q, STEP_DT);
        }
        assert!(!p.sprint, "no RTHuman record: the sprint gate shuts");
    }

    /// Gate A13 (`npc_actors/gates/a13_stance_view_emu.py`, sha256 `a145000d…eab3e89e`): the exe's mapper `0x426D90` with a kind-3
    /// record and the sprint gate's stance test `0x42BA86..0x42BAC9`, run from the bytes on the clean-load and Mattias heroes'
    /// actors (`gate_data/a13/a13_clean.tsv` sha256 `107592b1…193aad34`, `a13_mattias.tsv` `466a95f8…8ab1b183`). For each stance
    /// the port posts (0 and 2) the word after and the setter call equal the exe's, with and without a record and with the
    /// action AimedScan on, off or Idle; the sprint byte after the gate equals the exe's for bits 0 and 2 and without a record.
    /// The exe writes bits 1 and 3 as given (`& 3`) and its gate clears the sprint for them; the port's view holds those as an
    /// error (no mapper kind posts them, [`Stance::of_bits`]). Negative controls: a write that does not mask the word, and a
    /// gate that tests bit 1 only, each differ from a row.
    #[test]
    fn the_stance_view_matches_gate_a13() {
        fn hex(s: &str) -> u32 {
            u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap()
        }
        for name in ["clean", "mattias"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("gate_data/a13/a13_{name}.tsv"));
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let rows: Vec<Vec<&str>> = text.lines().filter(|l| !l.starts_with('#') && !l.starts_with("kind\t")).map(|l| l.split('\t').collect()).collect();
            let hero: Vec<u32> = rows.iter().find(|r| r[0] == "hero").unwrap()[3].split(',').map(hex).collect();
            let mut maps = 0;
            for r in rows.iter().filter(|r| r[0] == "map") {
                let v: Vec<&str> = r[3].split(',').collect();
                let (stance, action, before, after) = (hex(v[0]), hex(v[1]), hex(v[2]) as u16, hex(v[3]) as u16);
                let want_call = if v[4] == "-" { None } else { Some((hex(v[4]), hex(v[5]))) };
                if r[1] == "s0" {
                    assert_ne!(before | stance as u16, after, "{name}: the negative control, a write that keeps the old bits, is seen");
                }
                let Ok(s) = Stance::of_bits(stance as u16) else {
                    assert_eq!(after, (before & 0xFFFC) | stance as u16, "{name} {}: the exe writes bits {stance} as given", r[1]);
                    continue;
                };
                let mut world = World::new();
                let with_record = !r[1].starts_with("no_record");
                let e = if with_record { spawn_player(&mut world, Vec3::ZERO) } else { world.spawn((Transform::from_translation(Vec3::ZERO), AnimState::playing(CLIPS.idle))) };
                world.insert_one(e, HumanState { stance: hero[4], action, ..HumanState::default() }).unwrap();
                if with_record {
                    world.get::<&mut RtHuman>(e).unwrap().flags_3c = before;
                }
                let mut p = controller(Vec3::ZERO, e);
                let call = p.post_stance(&mut world, s);
                assert_eq!(call, want_call, "{name} {}: the setter 0x68CC00", r[1]);
                let got = world.get::<&RtHuman>(e).map(|rt| rt.flags_3c).unwrap_or(before);
                assert_eq!(got, after, "{name} {}: RTHuman +0x3C", r[1]);
                maps += 1;
            }
            assert_eq!(maps, 6, "{name}: s0, s2, AimedScan on / off, both RTHuman-less rows");
            let mut sprints = 0;
            for r in rows.iter().filter(|r| r[0] == "sprint") {
                let v: Vec<&str> = r[3].split(',').collect();
                let after = hex(v[2]) != 0;
                if v[0] != "-" && Stance::of_bits(hex(v[0]) as u16).is_err() {
                    assert!(!after, "{name} {}: the exe shuts the gate for bits {}", r[1], v[0]);
                    // the negative control: a gate testing bit 1 alone would keep bits 1
                    if hex(v[0]) == 1 {
                        assert_ne!(hex(v[0]) & 2 == 0, after, "{name}: a bit-1-only gate is seen");
                    }
                    continue;
                }
                let mut world = World::new();
                let e = if v[0] == "-" { world.spawn((Transform::from_translation(Vec3::ZERO), AnimState::playing(CLIPS.idle))) } else { spawn_player(&mut world, Vec3::ZERO) };
                if v[0] != "-" {
                    world.get::<&mut RtHuman>(e).unwrap().flags_3c = hex(v[0]) as u16;
                }
                let mut p = controller(Vec3::ZERO, e);
                // every other condition of the gate holds: a long move, the sprint stamp past its delay
                p.move_vec = Vec3::Z;
                p.clock = 10.0;
                p.sprint_stamp = 0.0;
                p.sprint = true;
                let stance = p.stance(&world).unwrap();
                p.sprint_gate(Gait::Run, STEP_DT, stance);
                assert_eq!(p.sprint, after, "{name} {}: the sprint byte +0x15D", r[1]);
                sprints += 1;
            }
            assert_eq!(sprints, 3, "{name}: bits 0, 2 and no record");
        }
    }

    /// Someone with an `Ai` record turns to where he is told to look without taking aim (`0x429FF2`); anyone else does not.
    #[test]
    fn a_minded_one_turns_to_where_he_looks() {
        for (minded, to) in [(true, Vec3::X), (false, Vec3::Z)] {
            let mut world = World::new();
            let e = spawn_player(&mut world, Vec3::ZERO);
            let mut p = controller(Vec3::ZERO, e);
            p.minded = minded;
            let q = flat_floor(0.0);
            p.update(&mut world, LocomotionInput { aim: Vec3::X, stance: Some(Stance::Neutral), ..Default::default() }, &q, STEP_DT);
            assert_eq!(p.facing_target(), to);
        }
    }

    /// One who was told nothing keeps the way he came into the world facing (scene `ai/soldier_takes_cover`: he comes at 180
    /// degrees), and turns from it when he is told.
    #[test]
    fn a_minded_one_stays_as_he_came() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        world.get::<&mut Transform>(e).unwrap().rotation = mercs2_core::glam::Quat::from_rotation_y(PI);
        let mut p = controller(Vec3::ZERO, e);
        p.minded = true;
        let q = flat_floor(0.0);
        let still = LocomotionInput { stance: Some(Stance::Neutral), ..Default::default() };
        for _ in 0..60 {
            p.update(&mut world, still, &q, STEP_DT);
        }
        assert!((p.yaw.abs() - PI).abs() < 1e-3, "{}", p.yaw);
        for _ in 0..60 {
            p.update(&mut world, LocomotionInput { aim: Vec3::X, ..still }, &q, STEP_DT);
        }
        assert!((p.yaw - PI * 0.5).abs() < 0.02, "{}", p.yaw);
    }

    /// Someone with an `Ai` record walks off, then jogs, then runs, and glides on for longer when he is told to stop: what
    /// the original's soldier does in `ai/soldier_path` (1.2 m/s for 0.17 s, 2.5 for 0.26, then 5; 1.2 m to come to rest).
    #[test]
    fn a_minded_one_walks_off_and_glides_longer() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let soldier = HumanPhysics { upright_walk_speed: 1.2, upright_jog_speed: 2.5, upright_run_speed: 5.0, upright_sprint_speed: 10.0, ..mattias() };
        p.activate(soldier);
        p.minded = true;
        let q = flat_floor(0.0);
        let mut frames = [0; 3];
        for _ in 0..60 {
            p.update(&mut world, walk(Vec3::X), &q, STEP_DT);
            match p.gait {
                Gait::Walk => frames[0] += 1,
                Gait::Jog => frames[1] += 1,
                Gait::Run => frames[2] += 1,
                _ => {}
            }
        }
        assert!((9..=12).contains(&frames[0]) && (14..=17).contains(&frames[1]), "{frames:?}");
        let from = p.pos.x;
        let mut posted = Vec::new();
        for _ in 0..40 {
            p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
            posted.append(&mut p.posts);
        }
        assert!((1.1..1.4).contains(&(p.pos.x - from)), "{}", p.pos.x - from);
        assert_eq!(posted, [EVENT_RUN_STOP]);
    }

    /// Let go after running: the run goes on for three frames, then the skid carries its speed down to 0 over a
    /// quarter second along the last direction.
    #[test]
    fn letting_go_of_a_run_skids() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(0.0);
        for _ in 0..60 {
            p.update(&mut world, walk(Vec3::X), &q, STEP_DT);
        }
        let mut speeds = Vec::new();
        for _ in 0..30 {
            p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
            speeds.push(horizontal_speed(&p));
        }
        assert!((speeds[1] - speeds[0]).abs() < 0.2 && speeds[1] > 3.0, "on for a moment: {speeds:?}");
        assert!(speeds[4] > 3.0 && speeds[10] < speeds[4], "then the skid: {speeds:?}");
        assert!(speeds[25] < 1e-3, "and still: {speeds:?}");
        assert!(p.velocity.z.abs() < 1e-4 && p.pos.x > 0.0);
    }

    /// The facing turns by an angular velocity: a half turn takes more than a frame and arrives.
    #[test]
    fn the_body_turns_toward_the_move() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(0.0);
        p.update(&mut world, walk(-Vec3::Z), &q, STEP_DT);
        p.update(&mut world, walk(-Vec3::Z), &q, STEP_DT);
        assert!(p.yaw.abs() < 1.0, "one frame does not turn round: {}", p.yaw);
        for _ in 0..60 {
            p.update(&mut world, walk(-Vec3::Z), &q, STEP_DT);
        }
        assert!((p.yaw.abs() - PI).abs() < 1e-2, "faces the move: {}", p.yaw);
        // The velocity followed the move at once.
        assert!(p.velocity.z < -5.0);
    }

    /// In the aim stance the body faces the aim and the move strafes.
    #[test]
    fn the_aim_stance_strafes() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(0.0);
        let input = LocomotionInput { move_dir: Vec3::X, stance: Some(Stance::Aim), aim: Vec3::new(0.0, -0.3, 1.0), ..LocomotionInput::default() };
        for _ in 0..30 {
            p.update(&mut world, input, &q, STEP_DT);
        }
        assert!(p.yaw.abs() < 1e-2, "faces the aim: {}", p.yaw);
        assert!(p.velocity.x > 5.0);
    }

    /// A jump leaves the ground at √(2·16.5·1.0) = 5.745 m/s, peaks near 1 m and lands; the air
    /// time runs from 0 while airborne and is −1 on the ground.
    #[test]
    fn jump_launches_and_lands() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(0.0);
        p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
        assert_eq!(p.state, CharacterState::OnGround);
        assert!(p.may_jump() && p.air_time() == -1.0);

        p.update(&mut world, LocomotionInput { jump: true, ..LocomotionInput::default() }, &q, STEP_DT);
        assert_eq!(p.state, CharacterState::Jumping { impulse: false });
        p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
        assert!((p.velocity.y - 5.745).abs() < 1e-3, "take-off {}", p.velocity.y);
        let mut peak = p.pos.y;
        for _ in 0..30 {
            p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
            peak = peak.max(p.pos.y);
        }
        assert!(peak > 0.9 && peak < 1.15, "apex {peak}");
        assert!(!p.may_jump(), "no jump mid-air: air time {}", p.air_time());
        for _ in 0..60 {
            p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
        }
        assert!(p.pos.y.abs() < 1e-4 && p.state == CharacterState::OnGround);
        assert_eq!(p.air_time(), -1.0);
    }

    /// The jump commands by the move's length.
    #[test]
    fn jump_moving_or_stationary() {
        assert_eq!(JumpCommand::of_move(Vec3::Z), JumpCommand::Moving);
        assert_eq!(JumpCommand::of_move(Vec3::Z * 0.75), JumpCommand::Stationary);
        assert_eq!(JumpCommand::of_move(Vec3::ZERO), JumpCommand::Stationary);
    }

    /// Crouched, any move past the first threshold goes at the crouch-walk speed.
    #[test]
    fn crouched_moves_at_crouch_walk_speed() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(0.0);
        for _ in 0..60 {
            p.update(&mut world, LocomotionInput { move_dir: Vec3::Z, crouch: true, ..LocomotionInput::default() }, &q, STEP_DT);
        }
        assert!(p.crouched);
        assert!((horizontal_speed(&p) - 1.5).abs() < 1e-3, "{}", horizontal_speed(&p));
    }

    /// The clip is idle standing, the run clip at run speed, the walk clip at walk speed.
    #[test]
    fn the_clip_follows_the_speed() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(0.0);
        for _ in 0..60 {
            p.update(&mut world, walk(Vec3::Z), &q, STEP_DT);
        }
        assert_eq!(world.get::<&AnimState>(e).unwrap().clip, CLIPS.run);
        for _ in 0..60 {
            p.update(&mut world, walk(Vec3::Z * 0.25), &q, STEP_DT);
        }
        assert_eq!(world.get::<&AnimState>(e).unwrap().clip, CLIPS.walk);
        for _ in 0..60 {
            p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
        }
        assert_eq!(world.get::<&AnimState>(e).unwrap().clip, CLIPS.idle);
    }

    /// Dropped into deep water, the swim FSM leaves land and buoyancy floats the body toward the
    /// surface waterline instead of sinking.
    #[test]
    fn swims_and_floats_in_deep_water() {
        let mut world = World::new();
        let start = Vec3::new(0.0, -3.0, 0.0);
        let e = spawn_player(&mut world, start);
        let mut p = controller(start, e);
        let q = deep_water(0.0);
        for _ in 0..240 {
            p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
        }
        assert!(p.swim.in_water(), "should be in water; swim state = {:?}", p.swim);
        let feet_y = p.pos.y - p.foot;
        assert!(
            feet_y > -SWIM_WATERLINE - 0.3 && feet_y < 0.3,
            "buoyancy should float the body to the surface waterline; feet_y = {feet_y}"
        );
    }

    /// While swimming the FSM plays the resolved swim clip; back on land the locomotion clips return.
    #[test]
    fn swimming_plays_the_swim_clip() {
        const SWIM: u32 = 0x52CC_8375; // a resolved shared swim clip hash
        let mut world = World::new();
        let start = Vec3::new(0.0, -3.0, 0.0);
        let e = spawn_player(&mut world, start);
        let mut p = controller(start, e);
        p.swim_clip = SWIM;

        let wet = deep_water(0.0);
        for _ in 0..60 {
            p.update(&mut world, walk(Vec3::new(0.0, 0.0, 1.0)), &wet, STEP_DT);
        }
        assert!(p.swim.in_water());
        assert_eq!(world.get::<&AnimState>(e).unwrap().clip, SWIM, "swimming should play the swim clip");

        let dry = flat_floor(-10.0);
        for _ in 0..180 {
            p.update(&mut world, walk(Vec3::new(0.0, 0.0, 0.25)), &dry, STEP_DT);
        }
        assert!(!p.swim.in_water());
        assert_eq!(world.get::<&AnimState>(e).unwrap().clip, CLIPS.walk, "on land the walk clip returns");
    }

    /// The entity is where the character is: a `Transform` written from outside the controller (a
    /// script's `Object.SetPosition` and `Object.SetYaw` on the hero) moves and turns the player, and
    /// the next frame's motion starts there.
    #[test]
    fn a_moved_entity_moves_the_player() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = flat_floor(450.0);
        p.update(&mut world, walk(Vec3::ZERO), &flat_floor(0.0), STEP_DT);

        let there = Vec3::new(3794.0, 450.0, -3911.0);
        {
            let mut t = world.get::<&mut Transform>(e).unwrap();
            t.translation = there;
            t.rotation = Quat::from_rotation_y(PI / 2.0);
        }
        p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
        assert_eq!(p.pos, there, "the player stands where the entity was put");
        assert!((p.yaw - PI / 2.0).abs() < 1e-3, "and faces the way it was turned; yaw = {}", p.yaw);
        assert_eq!(world.get::<&Transform>(e).unwrap().translation, there);

        // Walking on goes from there, along +X from a +X facing.
        for _ in 0..60 {
            p.update(&mut world, walk(Vec3::new(1.0, 0.0, 0.0)), &q, STEP_DT);
        }
        assert!(p.pos.x > there.x + 0.5, "the walk continues from the new place; x = {}", p.pos.x);
        assert!((p.pos.z - there.z).abs() < 1e-3, "straight along +X; z = {}", p.pos.z);
    }

    /// [`PlayerController::place`] moves the entity with the controller.
    #[test]
    fn place_moves_the_entity() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let there = Vec3::new(10.0, 2.0, -4.0);
        p.place(&mut world, there);
        assert_eq!(world.get::<&Transform>(e).unwrap().translation, there);
        p.update(&mut world, walk(Vec3::ZERO), &flat_floor(2.0), STEP_DT);
        assert_eq!(p.pos, there);
    }

    /// `ground_height` returning `None` means a gap, and the controller must fall through it rather
    /// than treat the absence as y = 0.
    #[test]
    fn no_ground_means_falling() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = controller(Vec3::ZERO, e);
        let q = open_air();
        for _ in 0..60 {
            p.update(&mut world, walk(Vec3::ZERO), &q, STEP_DT);
        }
        assert!(p.pos.y < -1.0, "with nothing to stand on the player falls; y = {}", p.pos.y);
        assert_eq!(p.state, CharacterState::InAir);
    }

    /// A human nothing posts to, placed above the ground, falls to it and stands, facing as it was placed, with
    /// no clips of its own.
    #[test]
    fn a_human_nothing_posts_to_falls_to_the_ground() {
        let mut world = World::new();
        let mut placed = Transform::from_translation(Vec3::new(0.0, 3.0, 0.0));
        placed.rotation = Quat::from_rotation_y(2.0);
        let e = world.spawn((placed,));
        let mut p = PlayerController::new(placed.translation);
        p.entity = Some(e);
        p.activate(mattias());
        let q = flat_floor(0.5);
        p.advance_unposted(&mut world, &q, STEP_DT);
        p.advance_unposted(&mut world, &q, STEP_DT);
        assert_eq!(p.state, CharacterState::InAir, "nothing holds it up where it was placed");
        for _ in 0..120 {
            p.advance_unposted(&mut world, &q, STEP_DT);
        }
        assert_eq!(p.state, CharacterState::OnGround);
        let t = *world.get::<&Transform>(e).unwrap();
        assert_eq!(t.translation, Vec3::new(0.0, 0.5, 0.0));
        assert!(t.rotation.dot(placed.rotation).abs() > 1.0 - 1e-5, "it faces as it did: {:?}", t.rotation);
    }

    /// Without the hero's record the controller does not run.
    #[test]
    #[should_panic(expected = "_HumanPhysics record was never activated")]
    fn no_record_no_update() {
        let mut world = World::new();
        let e = spawn_player(&mut world, Vec3::ZERO);
        let mut p = PlayerController::new(Vec3::ZERO);
        p.entity = Some(e);
        p.clips = Some(CLIPS);
        p.update(&mut world, walk(Vec3::ZERO), &flat_floor(0.0), STEP_DT);
    }
}

#[cfg(test)]
mod fn_vectors {
    use super::speed_fractions;
    use mercs2_formats::fn_vectors::Vectors;

    /// The vectors the exe's `FUN_0042BB50` gave (spec `tests/fn_vectors/0042bb50.yaml`, `mercs2_probe fn-vectors`).
    const VECTORS: &str = include_str!("../tests/fn_vectors/0042bb50.vec");
    /// The sha256 of the exe image the vectors were run on (the header's `image_sha256`).
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The NaN an invalid operation gives on x86 (the exe) and on the arm64 the tests run on (the port).
    /// Only that pair compares equal; any other NaN payload is a difference.
    fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    fn word_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(b[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// Covers the first set of the exe's outputs only: `eax+0x260..+0x26C` (the four fractions) and
    /// `eax+0x280..+0x28C` (their midpoints), from `ecx+0x20..+0x2C` and `eax+0x258`. The second set
    /// (`eax+0x270..+0x29C`), `eax+0x2A0..+0x2A8` and their inputs (`ecx+0x30..+0x48`, `eax+0x25C`) are not in
    /// the port, so `0x0042BB50` stays open. The function is SSE only (no x87 load), so a signalling NaN is
    /// quieted by the arithmetic on both sides and no NaN loosening is needed beyond [`same_bits`].
    #[test]
    fn fn_0042bb50_first_set_fractions_and_midpoints_part() {
        let v = Vectors::parse(VECTORS).expect("the 0042bb50 vectors parse");
        assert_eq!(v.header("function"), Some("0x0042bb50"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(!v.cases.is_empty(), "the vectors file has rows");
        let outputs = [0x260, 0x264, 0x268, 0x26C, 0x280, 0x284, 0x288, 0x28C];
        for case in &v.cases {
            assert_eq!(case.end.name(), "returned", "row {} ended", case.index);
            let (ecx, state, out) = (&case.inputs[0], &case.inputs[1], &case.outputs[0]);
            // The function writes only 0x260..0x2AC of the state record: the rest is the input, byte for byte.
            assert!(out[..0x260] == state[..0x260] && out[0x2AC..] == state[0x2AC..], "row {} wrote outside 0x260..0x2AC", case.index);
            let (s, t) = speed_fractions(
                f32::from_bits(word_at(ecx, 0x20)),
                f32::from_bits(word_at(ecx, 0x24)),
                f32::from_bits(word_at(ecx, 0x28)),
                f32::from_bits(word_at(ecx, 0x2C)),
                f32::from_bits(word_at(state, 0x258)),
            );
            let port = [s[0], s[1], s[2], s[3], t[0], t[1], t[2], t[3]];
            for (&off, p) in outputs.iter().zip(port) {
                let (exe, got) = (word_at(out, off), p.to_bits());
                assert!(
                    same_bits(exe, got),
                    "row {} +{off:#x}: exe {exe:#010x} port {got:#010x} (inputs ecx+0x28 {:#010x}, max {:#010x})",
                    case.index,
                    word_at(ecx, 0x28),
                    word_at(state, 0x258),
                );
            }
        }
    }
}

/// The job ap_player_actor's tests of private state of [`PlayerController`] against the exe's own bytes.
#[cfg(test)]
mod fn_vectors_ap_player_actor {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(b[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// `0x00426AC0`, with the stub of `0x4301A0` returning `powered` (`00426ac0.yaml` 1, `00426ac0_off.yaml` 0): the
    /// port's item is [`PlayerController::reset_air`]. The result byte, the words `+0x170`, `+0x174`, `+0x178`, `+0x1CC`,
    /// `+0x1D0`, `+0x41A`, the float at `+0x28` of the block `+0x2DC` points to, the number of calls of `0x42AD40`, and
    /// every other byte of the actor are compared on every row.
    fn run(text: &str, name: &str, powered: bool) {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00426ac0"));
        assert_eq!(v.header("name"), Some(name));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty());
        let (mut landed, mut quiet) = (0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let (pa, block) = (&c.inputs[0], &c.inputs[1]);
            let (pa_out, block_out, calls) = (&c.outputs[1], &c.outputs[2], &c.outputs[3]);
            let mut pc = PlayerController::new(Vec3::ZERO);
            pc.air_state = word_at(pa, 0x170) as AirState;
            pc.air_previous = word_at(pa, 0x174) as AirState;
            pc.airborne = pa[0x178] != 0;
            pc.word_1cc = word_at(pa, 0x1CC) as i32;
            pc.float_1d0 = f32::from_bits(word_at(pa, 0x1D0));
            pc.flag_41a = pa[0x41A] != 0;
            let mut limit = f32::from_bits(word_at(block, 0x28));
            let mut lands = 0u32;
            let got = pc.reset_air(powered, &mut limit, |_| lands += 1);
            let i = c.index;
            assert_eq!(u32::from(got), c.output_u32(0) & 0xFF, "al, case {i}");
            assert_eq!(u32::from(pc.air_state), word_at(pa_out, 0x170), "+0x170, case {i}");
            assert_eq!(u32::from(pc.air_previous), word_at(pa_out, 0x174), "+0x174, case {i}");
            assert_eq!(pc.airborne, pa_out[0x178] != 0, "+0x178 (a bool: any nonzero byte is set), case {i}");
            assert_eq!(pc.word_1cc as u32, word_at(pa_out, 0x1CC), "+0x1CC, case {i}");
            assert_eq!(pc.float_1d0.to_bits(), word_at(pa_out, 0x1D0), "+0x1D0, case {i}");
            assert_eq!(u8::from(pc.flag_41a), pa_out[0x41A], "+0x41A, case {i}");
            assert_eq!(limit.to_bits(), word_at(block_out, 0x28), "the float +0x28 of the block, case {i}");
            assert_eq!(lands, word_at(calls, 0), "calls of 0x42AD40, case {i}");
            for off in 0..pa.len() {
                if matches!(off, 0x170..=0x177 | 0x178 | 0x1CC..=0x1D3 | 0x41A) || (0x2DC..0x2E0).contains(&off) {
                    continue;
                }
                assert_eq!(pa[off], pa_out[off], "actor byte {off:#x} untouched, case {i}");
            }
            if lands > 0 {
                landed += 1;
            } else {
                quiet += 1;
            }
        }
        assert!(quiet > 0 && (landed > 0) == powered, "land calls on {landed} rows, none on {quiet}");
    }

    #[test]
    fn fn_00426ac0_reset_air() {
        run(include_str!("../tests/fn_vectors/00426ac0.vec"), "fn_00426ac0", true);
    }

    #[test]
    fn fn_00426ac0_reset_air_physics_off() {
        run(include_str!("../tests/fn_vectors/00426ac0_off.vec"), "fn_00426ac0_off", false);
    }
}
