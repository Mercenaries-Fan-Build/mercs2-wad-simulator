//! The on-foot character controller, moved here from the crate root unchanged.

use mercs2_core::glam::Vec3;
use mercs2_core::physics_query::PhysicsQuery;

// ---------------------------------------------------------------------------
//   CharacterController — faithful hkpCharacterProxy 5-state machine
// ---------------------------------------------------------------------------

/// Default gravity magnitude (world units/s²), downward.
///
/// `// CONFIRM-LIVE:` the retail value is `hkpWorldCinfo`'s gravity `hkVector4` (`FUN_008e2da0`),
/// initialized in a VMX128/SSE setup path that **does not decode** in either build
/// (`physics_code_map.md` §1/§10). This is a faithful modern default, not the exe's exact constant —
/// read it live off `hkpWorldCinfo` to pin. Overridable per controller (`CharacterController::gravity`).
pub const DEFAULT_GRAVITY: f32 = -9.81;

/// Default slope limit: cosine of the max walkable incline (~50°).
///
/// `// CONFIRM-LIVE:` retail source is the proxy cinfo `maxSlopeCosine` at `+0xa4`
/// (`FUN_0094dd30`, computed via `_CIcos`) — a VMX-heavy numeric not statically decoded. Faithful
/// default; read live to pin the exact angle.
pub const DEFAULT_MAX_SLOPE_COS: f32 = 0.642_787_6; // cos(50°)

/// The three core states of the recovered `hkpCharacterContext` machine (`FUN_0094d2e0`).
///
/// The retail machine registers five states — OnGround (id 2, `FUN_0094ce90`), InAir (id 3,
/// `FUN_0094d7b0`), Jumping (id 1, `FUN_00951ef0`), plus two game states Climbing/Ladder-Flying
/// (ids 5/6, built inline in `HumanPhysics::Activate FUN_004255c0`). This controller implements the
/// three **locomotion** states faithful to that machine; Climbing/Ladder are a `// CONFIRM-LIVE:`
/// deferred item (they need the ladder-volume game data, not physics — see `DEFERRED.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharacterState {
    /// State 2 — feet on a walkable surface; horizontal intent drives movement, no gravity.
    OnGround,
    /// State 1 — ascending from a jump impulse; gravity decelerates until apex, then → `InAir`.
    Jumping,
    /// State 3 — falling / airborne with reduced air control; lands → `OnGround`.
    InAir,
}

/// Per-frame movement intent handed to [`CharacterController::step`] (the game's `ControllerPlayer`
/// input, `0x6ca511b2`). `move_dir` is a desired *horizontal* direction (need not be unit; Y is
/// ignored) scaled internally by `move_speed`; `jump` is an edge-triggered jump request.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CharacterInput {
    /// Desired horizontal move direction in world space (Y ignored). Zero = stand still.
    pub move_dir: Vec3,
    /// Request a jump this frame (only honored while `OnGround`).
    pub jump: bool,
}

/// A faithful reimplementation of the retail on-foot controller: a swept-capsule
/// `hkpCharacterProxy` (`FUN_0094f2c0`) driven by the `hkpCharacterContext` OnGround/InAir/Jumping
/// state machine (`FUN_0094d2e0`), assembled by `HumanPhysics::Activate` (`FUN_004255c0`).
///
/// It queries the world through the [`PhysicsQuery`] seam only (`raycast` for ground/landing,
/// `move_character` for the swept collide-and-slide), so it runs against **any** `&dyn PhysicsQuery`
/// — the [`StaticCollision`](crate::StaticCollision) bridge today, the full `hkpWorld` later. Gravity, jump, slope and step
/// limits are handled here (the state machine); the swept move + step-follow come from the query impl.
///
/// `// CONFIRM-LIVE:` the per-frame *integrator* (`hkpWorld::step`) is VMX128 and does not decode
/// (`physics_code_map.md` §10); the semi-implicit Euler here is a faithful modern equivalent, not the
/// exe's exact solver. Tunables (`gravity`, `jump_speed`, `move_speed`, `air_control`, `max_slope_cos`)
/// are `// CONFIRM-LIVE:` defaults — data-driven, overridable, and to be pinned live.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterController {
    /// Capsule radius.
    pub radius: f32,
    /// Capsule total height (feet to crown).
    pub height: f32,
    /// Max ledge the feet auto-climb (`hkpCharacterProxy` step height).
    pub step_height: f32,
    /// Slope limit: cosine of the steepest walkable incline. See [`DEFAULT_MAX_SLOPE_COS`].
    pub max_slope_cos: f32,
    /// Horizontal ground/air speed applied to a unit `move_dir`.
    pub move_speed: f32,
    /// Upward launch speed on jump.
    pub jump_speed: f32,
    /// Gravity (negative = down). See [`DEFAULT_GRAVITY`].
    pub gravity: f32,
    /// Fraction `[0,1]` of horizontal authority retained while airborne.
    pub air_control: f32,
    /// Feet position (world space).
    pub position: Vec3,
    /// World velocity (horizontal is intent-driven; `y` is integrated by gravity/jump).
    pub velocity: Vec3,
    /// Current locomotion state.
    pub state: CharacterState,
}

impl CharacterController {
    /// Build a controller standing on the ground at `position` (feet), with the given capsule.
    /// Tunables default to the `// CONFIRM-LIVE:` faithful values; set the fields to override.
    pub fn new(position: Vec3, radius: f32, height: f32) -> Self {
        Self {
            radius,
            height,
            step_height: 0.4,
            max_slope_cos: DEFAULT_MAX_SLOPE_COS,
            move_speed: 5.0,
            jump_speed: 6.0,
            gravity: DEFAULT_GRAVITY,
            air_control: 0.35,
            position,
            velocity: Vec3::ZERO,
            state: CharacterState::OnGround,
        }
    }

    /// Horizontal desired velocity for this frame from the input intent.
    fn desired_horizontal(&self, input: &CharacterInput) -> Vec3 {
        let flat = Vec3::new(input.move_dir.x, 0.0, input.move_dir.z);
        if flat.length_squared() > 1e-8 {
            flat.normalize() * self.move_speed
        } else {
            Vec3::ZERO
        }
    }

    /// Blend the current horizontal velocity toward `intent` by `air_control` (reduced authority
    /// while airborne, per `hkpCharacterStateInAir` air-control setter `FUN_0094d780`).
    fn air_horizontal(&self, intent: Vec3) -> Vec3 {
        let cur = Vec3::new(self.velocity.x, 0.0, self.velocity.z);
        cur + (intent - cur) * self.air_control.clamp(0.0, 1.0)
    }

    /// Advance the character one fixed step of `dt` seconds against `phys`, running the state machine
    /// (gravity, jump, ground/air transitions), the swept move, and slope/step limits. Mutates
    /// `position`, `velocity`, and `state`. Faithful to the recovered 5-state machine (three
    /// locomotion states); see the type docs for the `// CONFIRM-LIVE:` integrator note.
    pub fn step(&mut self, phys: &dyn PhysicsQuery, input: CharacterInput, dt: f32) {
        let intent = self.desired_horizontal(&input);
        match self.state {
            CharacterState::OnGround => {
                self.velocity.y = 0.0;
                if input.jump {
                    // OnGround → Jumping: apply the launch impulse, then move as airborne this frame.
                    self.velocity.y = self.jump_speed;
                    self.state = CharacterState::Jumping;
                    self.velocity.x = intent.x;
                    self.velocity.z = intent.z;
                    self.airborne_move(phys, dt);
                } else {
                    self.velocity.x = intent.x;
                    self.velocity.z = intent.z;
                    // Grounded move: swept collide-and-slide + step-follow within `step_height`.
                    let delta = Vec3::new(intent.x, 0.0, intent.z) * dt;
                    let moved = phys.move_character(self.position, delta, self.radius, self.height, self.step_height);
                    // Re-probe: is there still walkable ground under the feet? (walk-off-edge test)
                    if let Some(gy) = self.probe_ground_below(phys, moved) {
                        self.position = Vec3::new(moved.x, gy, moved.z);
                    } else {
                        // Stepped off an edge → fall.
                        self.position = moved;
                        self.state = CharacterState::InAir;
                    }
                }
            }
            CharacterState::Jumping => {
                self.velocity.y += self.gravity * dt;
                let h = self.air_horizontal(intent);
                self.velocity.x = h.x;
                self.velocity.z = h.z;
                self.airborne_move(phys, dt);
                // Apex reached → fall.
                if self.state == CharacterState::Jumping && self.velocity.y <= 0.0 {
                    self.state = CharacterState::InAir;
                }
            }
            CharacterState::InAir => {
                self.velocity.y += self.gravity * dt;
                let h = self.air_horizontal(intent);
                self.velocity.x = h.x;
                self.velocity.z = h.z;
                self.airborne_move(phys, dt);
            }
        }
    }

    /// Walkable-ground height directly under `feet` within the step band, honoring the slope limit.
    /// Uses a downward raycast (the `hkpWorldRayCaster` floor-probe the retail controller shares).
    fn probe_ground_below(&self, phys: &dyn PhysicsQuery, feet: Vec3) -> Option<f32> {
        let hit = phys.raycast(feet + Vec3::Y * self.step_height, -Vec3::Y, self.step_height * 2.0)?;
        if hit.normal.y.abs() < self.max_slope_cos {
            return None; // too steep to stand on
        }
        let y = hit.point.y;
        if y <= feet.y + self.step_height && y >= feet.y - self.step_height {
            Some(y)
        } else {
            None
        }
    }

    /// Airborne integration: horizontal collide-and-slide (no ground snap) + vertical gravity/jump
    /// integration, with a landing test on the way down that transitions back to `OnGround`.
    fn airborne_move(&mut self, phys: &dyn PhysicsQuery, dt: f32) {
        // Horizontal collide-and-slide only (step = 0 disables step-up while airborne). We keep our
        // own integrated Y, so any ground snap the query applies is discarded here.
        let hdelta = Vec3::new(self.velocity.x, 0.0, self.velocity.z) * dt;
        let slid = phys.move_character(self.position, hdelta, self.radius, self.height, 0.0);
        let mut np = Vec3::new(slid.x, self.position.y, slid.z);

        let vy_dt = self.velocity.y * dt;
        let target_y = np.y + vy_dt;

        if self.velocity.y <= 0.0 {
            // Descending: probe for a floor within the fall this frame (+ a step of tolerance).
            let descent = (-vy_dt).max(0.0);
            if let Some(hit) = phys.raycast(np + Vec3::Y * self.step_height, -Vec3::Y, self.step_height + descent) {
                let ground_y = hit.point.y;
                if target_y <= ground_y && hit.normal.y.abs() >= self.max_slope_cos {
                    // Landed.
                    np.y = ground_y;
                    self.velocity.y = 0.0;
                    self.state = CharacterState::OnGround;
                    self.position = np;
                    return;
                }
            }
        }
        np.y = target_y;
        self.position = np;
    }
}
