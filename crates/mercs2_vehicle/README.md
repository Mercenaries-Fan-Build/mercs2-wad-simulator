# mercs2_vehicle

The vehicle actor family of the Mercenaries 2 reimplementation: the game's custom raycast
drive model, the command-ring control transport, and the vehicle/on-foot camera modes.

## What it is

A leaf library crate. It owns everything a drivable vehicle is in the reimplemented engine:

- **The vehicle ECS component set** — `Vehicle` (class tag + gameplay handle), `ChassisBody` (the
  chassis rigid body), `WheelSet`/`Wheel` (per-wheel hardpoint, contact, suspension state),
  `VehicleControls` (the drive-object input fields), `VehicleRuntime` (per-frame scratch: forward
  speed, donut phase, round-robin wheel index), `VehicleTuning`/`AxleTuning`, and `Seating`/`Seat`.
- **The drive model** (`drive.rs`) — a custom raycast car/tank simulation: wheel rays → suspension
  spring → per-axle friction → traction/torque impulse, integrated on a minimal chassis body. Cars
  (and the 2-wheel bike variant) and tanks are simulated; helicopters and jets are recognised
  for routing and camera selection, with their `applyAction` simulation still to land
  (`DEFERRED.md`).
- **The boat** (`boat.rs`) — the boat actor from pc-v10, on a `_BoatPhysics` record
  (`mercs2_formats::boat_physics`): the pre-step, thrust, steering, the four flotation springs at
  the corners of the collision shape's box, drag, the extra gravity out of the water and
  self-righting. Its body is the executable's own: built from the model's `PHY2` by CreatePhysics
  (`mercs2_physics::hkp::body::create_physics`) and set up by the hull setup `FUN_00446930`
  (`Boat::from_body`: the box from the shape's getAabb, the spring records, the centre of mass,
  `HullFriction`, the contact listener; the roll and pitch coefficients through the executable's
  sine table `0xCF2900`, `mercs2_core::sine`). The action's impulses go through the
  motion's virtuals (applyLinearImpulse, applyPointImpulse for the four springs,
  applyAngularImpulse, setAngularVelocity, and setLinearVelocity in self-righting), each after the
  wake `FUN_008DDA50`, on a `BoatBody`. The action is skipped for a dt' under 1e-4; the body's step
  is not. Every function is its listing's operation order and width (scalar SSE floats, x87 at 53
  bits where the listing has x87, `mercs2_physics::hkp::{sse, x87}`), and the springs place their
  corners with the D3DX import `mercs2_physics::hkp::body::d3dx_vec3_transform_coord`.
  The pre-step takes the byte the game's walker hands it (`full`: the frame's first physics
  substep, `0x416AD7`), without which it runs the pitch and roll states only. Its two world queries
  come through `BoatWorld`: `water` is the executable's waterline query `FUN_00480440` with flag 1
  on a point (x, y, z), answering the height for a point at or under the surface, and `ground` the
  ground query `FUN_004423A0` (`GroundAnswer`: AL, h and the normal; a ray cast down at the terrain
  cell's collision shape, `mercs2_physics::hkp::ground`). The pre-step asks `water` at the body's
  place (`0x446EA5`) and over each spring's patch (`FUN_00447650`, `0x447729`), each point 100 m
  (`0xB92870`) under the place it is for, and keeps `-FLT_MAX` (`0xBEAA50`) where the query answers
  false; it stores the ground's h and replaces it with `-FLT_MAX` on AL = 0 (`0x446E53`, `0x446E5D`).
  The engine answers `water` with `mercs2_water::waterline` and `ground` through the Havok world's
  terrain cells (`mercs2_engine::riding::BoatAround`, `HavokGame::ground`).
- **The boat's gate** (`boat_gate.rs`, tables in `gate_data/boat_action/`) — the pre-step, the
  contact timers and thrust, steering, the springs, drag with self-righting and the sleep answer
  against the executable's own bytes, step by step and stage by stage, on the captured boats; the
  hull setup and the owner's command handler too. The generators are the notes repo's
  [`boat/gate/`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/tree/main/docs/reverse_engineer/boat/gate).
- **The boat in the Havok world** (`boat_havok.rs`) — `BoatHavok`: the handles of the boat's rigid
  body and of the action its actor is in the one world (`mercs2_physics::hkp::HavokWorld`, which
  holds the body's motion, the islands, the broadphase and the step), and the contact count its
  listener keeps (`ContactPointCounter`, copied into the actor before the action is applied). The
  boat's side of the game's link is here too: `LINK_WAKES_ON_ADD` (`link + 0x5A`), the action's "may
  sleep" answer `Boat::may_sleep` (`0x447300`: afloat, or touched within the last second, it may
  not), and the wake its owner's command handler asks for on a payload that is not 0.0
  (`VehicleControls::boat_wake`, `0x4357DA`). The add queue, the links and the frame's step are the
  engine's (`mercs2_engine::havok`).
- **Seats** (`components.rs`) — `Seats`/`SeatNode`: an entity's `SeatLink` records
  (`mercs2_formats::seat_link`) with each seat's node in the model, and `Seats::of_type`, the
  executable's seat-type pick (`d`, `g`, `c`, `p`). `Dormant` marks a placed vehicle nobody has
  entered, which the drive steps leave alone.
- **The command ring** (`command.rs`) — a bounded multi-consumer *broadcast* queue of
  `{target handle, command-id, float payload, aux}` records, plus the per-class `handle_command`
  switch that turns a command-id into a field write on `VehicleControls`: the car's `FUN_00437300`
  (Turn stored negated and clamped, so the drive holds positive right; throttle and reverse swapped
  by the car's regime; handbrake `+0x34`; the `+0x38` channel) and the boat's `FUN_00435790` (each
  payload as it comes). Three rings: car/tank, boat, helicopter; the helicopter's records go to the
  engine's physics owner queue, whose handler `FUN_004396C0` writes the actor.
- **The input record and the vehicle mappers** (`controls.rs`) — the per-frame record the
  executable fills (`FUN_004FB270`: pad bytes through the 40/255 rescaled dead zone, a held key ORing
  255 into its pad byte, the mouse; `InputRecord::axis` = `FUN_005EDC40`), and one mapper per ridden
  thing from the record to its command records, in the executable's order: car `FUN_006988A0`
  (the stick gate `x·(1 + √2 − m)`, the keys' ±1 added after the clamp, Space and C as handbrake),
  boat `FUN_00699000` (raw stick), tank `FUN_00699B40`, helicopter `FUN_00699530`, and the look
  records of their common tail `FUN_00697790`. The car handler's steering curve `FUN_00436030` is
  `steering_curve`.
- **The camera modes** (`camera.rs`) — mode selection driven by the *ridden object* (`CameraMode`),
  a per-mode `CameraPreset`, and `chase_pose` producing eye/target/FOV; and the car camera
  `CarCamera` (`FUN_00716E30`, which boats ride too), built from the seat's `CameraCarPreset`: the
  free-look timer and its fade back (`FUN_00717780`), the parked hold under 2 m/s, the look deltas
  from the mouse or, on a frame without mouse motion, the smoothed stick (`0x7171F2`–`0x7172B0`),
  the recentre after a look-back, through which the mouse keeps turning the view, the heading
  spring (`FUN_0070D360`), the velocity heading while reversing, look-back, the pitch clamp with
  the vehicle-pitch filter, and the distance and FOV with speed. Its tests step it beside a
  transcription of those listings.
- **The hijack FSM + turret aim** (`hijack.rs`) and the **engine-side bodies** for the `Vehicle.*` /
  `Camera.*` Lua namespaces (`lua_surface.rs`).
- **The ECS glue** (`system.rs`) — `pump_car_ring` / `pump_boat_heli_ring` / `pump_helicopter_ring`
  then `drive_step_system`
  (tanks; a car's and a bike's actor is the Havok world's in `mercs2_engine::havok`, and
  `pump_car_ring` hands back their records for the car owner's slot `0x437300`; `pump_helicopter_ring` hands back
  every record for the helicopter and winch handlers; the engine's physics owner queue dispatches both at the first
  substep's start), and the boats' parts of the Havok world's step, which the engine runs in
  order: `boat_wake_system`, `boat_place_system`, `boat_pre_step_system` (one boat at a time, as the
  engine's walk of its walker list reaches it), `boat_action_system` (the
  world's action callback) and `boat_transform_system`.

Wheel raycasts go through `mercs2_core::PhysicsQuery`. The one physics crate the vehicle crate
depends on is `mercs2_physics`, for the boat's Havok body (`hkp`); `mercs2_core::sine` gives it the
executable's sine table.

## Where it comes from

The retail PC exe is the oracle. The crate's source cites
[`docs/reverse_engineer/vehicle_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_code_map.md) (+ [`docs/data/vehicle_code_map.json`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/data/vehicle_code_map.json)) and
`camera_code_map.md` throughout.

Key decoded facts the source records:

- The drive model is a **custom raycast sim built from nine `hkpUnaryAction`-derived actor classes —
  NOT the Havok Vehicle Kit** (there are zero `hkpVehicle*` classes on PC). `CarPhysicsV2` applyAction
  = `FUN_0044db60`, `TankPhysics` = `FUN_00454d80`, `BoatPhysics` = `FUN_00447260`,
  `HelicopterPhysics` = `FUN_00453760`.
- A Ghidra **noreturn-on-sqrt defect** had previously truncated every physics function at its first
  `sqrt`; the math decoded here is post-fix (code map §0).
- Wheel raycast scheduler `FUN_0044d9b0` (full raycast when fast, else one wheel/frame round-robin);
  per-wheel ray `FUN_0044e2c0`; ground-normal average `FUN_0044cc90`; per-axle friction
  `FUN_00449dc0` / `FUN_004571b0`; traction impulse `FUN_0044a970`.
- The donut / turn **sine LUT** is `DAT_00cf2900`, indexed `(t·f) & 0x1fff` ⇒ 0x2000 entries over
  one full turn; its entries are the exe's (`mercs2_core::sine`).
- Tuning blocks: `_CarPhysicsV2` = 0x18c bytes / 99 dwords (registrar `FUN_0063e8b0`, ctor
  `FUN_00449460`), `_TankPhysics` = 0x78 (`FUN_0063e980`). `tuning.rs` carries the decoded
  dword → runtime-field scatter map.
- The command rings are **standalone broadcast queues** on PC (not fields inside the per-class
  controller singletons — that was the Xbox layout): car/tank ring `0x011C0230` (cap 0x200, enqueue
  `FUN_00538c90`), boat ring `0x011C2478` (cap 100, enqueue `FUN_00538d20`), helicopter ring
  `0x011BF450` (cap 100, enqueue `0x00538C00`), subscriber
  registration `FUN_004068d0`, pump `FUN_00532f80` from the game layer (idx 4) of the master tick
  (call site `0x004c990c`). Command IDs (`cmd::TURN = 0x3483DBF1`, …) are bit-identical Xbox↔PC and
  used verbatim.
- Camera **modes are data, not code branches**: each controlled object carries a mode-specific
  component (`CameraCarPreset` `FUN_006401b0` / `CameraTank` / `CameraTurret` / `CameraHelicopter` /
  `HumanCameraModifier`), and `FUN_0060f6d0` selects by the ridden object (`4` = vehicle chase,
  `3` = on-foot).
- Signs: model +X is the vehicle's left (`hp_seat_fl` is at +X). The players' Turn record is
  positive left; the boat's actor holds it so, the car's drive object negated (positive right), and
  `drive.rs` steers right for a positive `VehicleControls::turn`. The tests
  `stick_left_steers_the_car_left` and `stick_left_steers_the_boat_left` drive keyboard A through the
  mappers, the rings and the handlers and see the vehicle yaw toward +X.
- The car's regime (`VehicleRuntime::reverse`, the drive object's `+0x98 == 0`): asked to change
  while slower than 2 m/s forward, braking past 0.9 and accelerating under 0.1 (`FUN_0044A6A0`), it
  changes after the hold `+0x274` reaches ±0.1 (`FUN_0044A620`). In reverse the handler puts the
  reverse key in `+0x2C`, which drives backward, and the throttle in `+0x30`, the brake.
- The Lua binding seam: `crates/mercs2_script/src/bindings/vehicle.rs` (`REQUIRED` table VA
  `0xB98918`, 40 cfuncs) and `.../camera.rs` (table VA `0xB9A530`, 7 cfuncs) wrap the real bodies in
  `lua_surface.rs`. Seat/enter-exit state mirrors the ring-1 applier `FUN_0053f110`.

## Usage

```rust
use glam::Vec3;
use mercs2_core::{Transform, World};
use mercs2_vehicle::{
    cmd, drive_step_system, pump_car_ring, ChassisBody, CommandRecord, CommandRing, DonutLut,
    Vehicle, VehicleClass, VehicleControls, VehicleRuntime, VehicleTuning, Wheel, WheelSet,
};
use mercs2_vehicle::lua_surface;

let mut world = World::new();

// Spawn a tank with the full drive + seating component set (a car's drive is the Havok world's).
let tank = lua_surface::spawn_vehicle(
    &mut world,
    Transform::from_translation(Vec3::new(0.0, 0.85, 0.0)),
    Vehicle::new(VehicleClass::Tank, 0x1000),  // gameplay handle (uGuid)
    ChassisBody::new(1200.0),                  // mass, kg
    VehicleControls::default(),
    WheelSet(vec![
        Wheel::new(Vec3::new(-0.8, 0.0,  1.3), /*front*/ true,  /*steered*/ true,  /*powered*/ false),
        Wheel::new(Vec3::new( 0.8, 0.0,  1.3), true,  true,  false),
        Wheel::new(Vec3::new(-0.8, 0.0, -1.3), false, false, true),
        Wheel::new(Vec3::new( 0.8, 0.0, -1.3), false, false, true),
    ]),
    VehicleTuning::default(),
    VehicleRuntime::new(),
    lua_surface::default_car_seating(),
);

// Drive it over the command ring: subscribe once, enqueue, pump, then step.
let mut ring = CommandRing::car();
let channel = ring.subscribe().expect("ring has a free subscriber slot");
ring.enqueue(CommandRecord::new(0x1000, cmd::TURN, 0.25));

let lut = DonutLut::new();
// `phys` is any &dyn mercs2_core::PhysicsQuery — the wheel rays land on it.
let car_records = pump_car_ring(&mut world, &mut ring, channel)?; // a car's, for its owner's slot
drive_step_system(&mut world, phys, &lut, 1.0 / 60.0);

let speed = world.get::<&VehicleRuntime>(tank).unwrap().fwd_speed;
```

Seat / camera surface (the Lua bodies), same `World`:

```rust
use mercs2_vehicle::{lua_surface, CameraMode, SeatKind};

lua_surface::enter(&mut world, car, player, SeatKind::Driver);   // -> Option<seat index>
assert_eq!(lua_surface::camera_mode(&world, player), CameraMode::Car);
let pose = lua_surface::vehicle_camera_pose(&world, player, /*look_yaw*/ 0.0, /*look_pitch*/ 0.0);
lua_surface::exit(&mut world, player);
```

Order matters: pump the rings **first**, then run the drive step — that is where `FUN_00532f80`
sits relative to the vehicle drive step in the master tick (`system.rs`).

## Modules

| module | owns |
|---|---|
| `lut` | the donut/turn sine LUT (`DAT_00cf2900`, 8192 entries, `& 0x1fff`). |
| `tuning` | the `_CarPhysicsV2` (0x18c) / `_TankPhysics` (0x78) tuning-block → actor-field map. |
| `components` | the vehicle ECS component set (defined here, per the crate carve rule). |
| `command` | the broadcast command rings + the per-class `HandleCommand` switch. |
| `controls` | the per-frame input record, the vehicle mappers, the look records, the steering curve. |
| `drive` | the decoded raycast/suspension/per-axle-friction/torque-falloff/donut drive math. |
| `camera` | the data-driven camera modes, presets, the chase pose, and the car camera. |
| `hijack` | the hijack lifecycle FSM (`HijackFsm`/`HijackState`) and `TurretAim`. |
| `lua_surface` | real engine bodies behind the `Vehicle.*` / `Camera.*` Lua namespaces. |
| `system` | the ECS drive-step system + the command-ring pumps. |

## Notes / gotchas

- **The speed / suspension / friction / brake tuning and the `CameraPreset` / `chase_pose` math are
  stand-ins, not authored values.** The `_CarPhysicsV2` / `_TankPhysics` schema defaults are recovered
  (`tuning::schema`, engine units), but those drive-model fields keep model-scale values until the engine→model unit bridge is confirmed live.
  The car camera reads its vehicle's `CameraCarPreset`. Everything
  unread is marked `CONFIRM-LIVE` in the source and listed in `DEFERRED.md` under "Faithful blockers".
- Not modelled, for the reads they rest on are not done: the car handler's steering curve's
  condition (`actor->vt[0x30]()`), so the curve is not applied; the tank's own handler, so its
  mapper's records are not posted (the game posts the stick's throttle, reverse and turn through the
  car handler); the helicopter mapper's winch branch; the car camera's spring easing, the velocity
  blend of its heading, its extra distance and the in-vehicle view; what the car's `+0x38` channel
  drives.
- The command-**ID hash function** is unknown; the constants in `command::cmd` are used verbatim
  because they are exactly what the ring compares against.
- The rings are **broadcast**: every subscriber sees every record once, and a record is only
  compacted away when no subscriber still carries its bit. Subscribe once (`CommandRing::subscribe`)
  and keep the channel id — do not re-subscribe per frame.
- The exe's wheel-ray scheduler is **amortised** (one wheel per frame when slow); the reimpl mirrors
  that rather than raycasting every wheel every frame. Raycasting all wheels always is listed in
  `DEFERRED.md` as a non-faithful improvement.
- `Car`/`Bike`, `Tank` and `Boat` are simulated. `Helicopter`/`Jet` are routed by the command pump
  and select camera modes, but have no `applyAction` step.
- A boat collides with the fixed bodies of the Havok world only (the streamed terrain tiles and
  props the engine builds, `mercs2_engine::havok`): its list's children, or its bare hull, against
  their shapes, through the ported narrowphase, contact manager and solver. A boat model that builds
  several bodies is an error when it is built. Parked vehicles have no Havok body. Two boats whose
  boxes meet are a hard error (the island merge `0x6B1200`).
- The game's add-queue flush's entry is not determined; the flush at the end of each drain of the
  streamer's operations (`HavokWorld::flush`) and the boats' flush before their pre-step
  (`HavokWorld::enter`) are INFERRED. A unit taken out while its bodies wait in the queue (an insert
  and a removal in one drain) is a hard error.
- A boat's world gravity (−9, `hkp::World`) is the opening level's world in the capture
  `20261103_new-game-first-mission-start`.
- The entity's `Transform` is the boat body's: a transform written from outside (the spawn, a move
  by script) places the body as setPositionAndRotation does.
- Canonical space is game space (left-handed, +Y up, +Z forward) — see the `forward_axis_is_plus_z`
  test.
