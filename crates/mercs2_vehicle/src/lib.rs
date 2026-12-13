//! `mercs2_vehicle` — the Vehicle actor family + custom **raycast** drive model, command-ring
//! control transport, and vehicle/on-foot camera modes.
//!
//! The exe is the oracle: [`docs/reverse_engineer/vehicle_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/vehicle_code_map.md)
//! (+ [`docs/data/vehicle_code_map.json`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/data/vehicle_code_map.json),`camera_code_map.md`). The drive model is DECODED as a
//! **custom raycast car / tank / boat / heli sim** — nine `hkpUnaryAction`-derived actor classes —
//! **NOT** the Havok Vehicle Kit (there are zero `hkpVehicle*` classes on PC). A prior Ghidra
//! noreturn-on-sqrt defect had truncated every physics fn at its first `sqrt`; the decoded math
//! below is now trustworthy (code map §0).
//!
//! Layout:
//! - [`lut`]       — the donut/turn sine LUT `DAT_00cf2900` (8192-entry, `& 0x1fff`).
//! - [`tuning`]    — the `_CarPhysicsV2` (0x18c) / `_TankPhysics` (0x78) tuning-block → field map.
//! - [`components`]— the vehicle ECS component set (defined in THIS crate per the carve rule).
//! - [`command`]   — the broadcast command transport (car/tank ring `0x011C0230` cap 0x200,
//!   boat ring `0x011C2478` cap 100, helicopter ring `0x011BF450` cap 100) + the per-class
//!   `HandleCommand` switch.
//! - [`controls`]  — the per-frame input record and the vehicle mappers that turn it into command
//!   records and look records.
//! - [`drive`]     — the decoded per-axle-friction + torque-falloff + donut-LUT drive math.
//! - [`camera`]    — the data-driven camera modes (`CameraCarPreset`/`Tank`/`Turret`/`Helicopter`) and
//!   the car camera ([`camera::CarCamera`]).
//! - [`hijack`]    — the `Vehicle.Hijack*` lifecycle FSM ([`HijackFsm`]) + [`TurretAim`].
//! - [`lua_surface`]— real engine bodies for the `Vehicle`/`Camera` Lua namespaces (binding seam).
//! - [`system`]    — the ECS drive-step system + command pump.
//!
//! Runtime order (`vehicle_code_map.md` §1.4): pump the rings ([`pump_car_ring`] /
//! [`pump_boat_heli_ring`]) FIRST, then [`drive_step_system`] — that is where the pump
//! (`FUN_00532f80`) sits relative to the drive step in the master tick.
//!
//! Simulated here: [`VehicleClass::Tank`] ([`TankActor`]). A car's and a bike's actor is the Havok
//! world's action (`mercs2_engine::havok`), which takes the car ring's records for it
//! ([`pump_car_ring`] hands them back); the boat's actor is the Havok world's too ([`boat`]).
//! Helicopter / Jet are recognised for command-ring routing and camera-mode selection; their
//! `applyAction` sims land in a later pass (`DEFERRED.md`).
//!
//! Wheel raycasts are grounded on `mercs2_core::PhysicsQuery`; this crate never
//! depends on `mercs2_physics`.
//!
//! The authored tuning schema defaults are recovered ([`tuning::schema`], in engine units); the
//! engine→model unit bridge, the per-wheel field labels and the camera preset float layout are NOT
//! decoded (field names / strings are stripped on PC). Those sites are marked `CONFIRM-LIVE` in-source
//! and tracked in `DEFERRED.md`; the camera preset values are structural placeholders, not oracle values.

pub mod boat;
#[cfg(test)]
mod boat_gate;
pub mod boat_havok;
pub mod camera;
pub mod command;
pub mod components;
pub mod controls;
pub mod drive;
pub mod hijack;
pub mod lamps;
pub mod lua_surface;
pub mod lut;
pub mod rotor;
pub mod system;
pub mod tuning;

pub use camera::{chase_pose, CameraMode, CameraPose, CameraPreset};
pub use command::{cmd, handle_command, CommandRecord, CommandRing};
pub use components::{
    CameraPresets, ChassisBody, Dormant, GunMount, GunMounts, Seat, SeatKind, SeatNode, Seating, Seats, Vehicle, VehicleClass, VehicleControls,
    VehicleRuntime, VehicleTuning, Wheel, WheelSet, DEFAULT_VEHICLE_HEALTH,
};
pub use drive::{DriveSim, TankActor, VehicleActor};
pub use hijack::{HijackFsm, HijackState, TurretAim};
pub use lut::DonutLut;
pub use system::{boat_action_system, boat_place_system, boat_pre_step_system, boat_transform_system, boat_wake_system, drive_step_system, pump_boat_heli_ring, pump_car_ring, pump_helicopter_ring};
pub use tuning::AxleTuning;

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Quat, Vec3};
    use mercs2_core::physics_query::ClosestPoint;
    use mercs2_core::{PhysicsQuery, RayHit, Transform, World};

    /// A flat ground plane at `y` for the wheel raycasts.
    struct FlatGround {
        y: f32,
    }
    impl PhysicsQuery for FlatGround {
        fn raycast(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<RayHit> {
            if dir.y.abs() < 1e-6 {
                return None;
            }
            let t = (self.y - origin.y) / dir.y;
            if t < 0.0 || t > max {
                return None;
            }
            Some(RayHit {
                point: origin + dir * t,
                normal: Vec3::Y,
                distance: t,
                entity: None,
            })
        }
        fn closest_point(&self, _p: Vec3, _max: f32) -> Option<ClosestPoint> {
            None
        }
        fn move_character(&self, pos: Vec3, delta: Vec3, _r: f32, _h: f32, _s: f32) -> Vec3 {
            pos + delta
        }
    }

    /// A standard 4-wheel car: front (steered, unpowered) + rear (powered) at the four corners.
    fn car_wheels() -> WheelSet {
        WheelSet(vec![
            Wheel::new(Vec3::new(-0.8, 0.0, 1.3), true, true, false),
            Wheel::new(Vec3::new(0.8, 0.0, 1.3), true, true, false),
            Wheel::new(Vec3::new(-0.8, 0.0, -1.3), false, false, true),
            Wheel::new(Vec3::new(0.8, 0.0, -1.3), false, false, true),
        ])
    }

    fn spawn_test_car(world: &mut World, handle: u32, y: f32) -> hecs::Entity {
        lua_surface::spawn_vehicle(
            world,
            Transform::from_translation(Vec3::new(0.0, y, 0.0)),
            Vehicle::new(VehicleClass::Car, handle),
            ChassisBody::new(1200.0),
            VehicleControls::default(),
            car_wheels(),
            VehicleTuning::default(),
            VehicleRuntime::new(),
            lua_surface::default_car_seating(),
        )
    }

    /// A spawned vehicle is a damageable body: it carries a `Health` pool, so the combat system's hit
    /// applier and radial-blast sweep (both of which select on `mercs2_core::Health`) can see it. It is
    /// NOT a person — no `Human` marker — so shots spark off it rather than draw blood.
    #[test]
    fn spawned_vehicle_is_damageable_but_not_human() {
        let mut world = World::new();
        let e = spawn_test_car(&mut world, 0x1000, 0.85);
        let h = *world.get::<&mercs2_core::Health>(e).expect("vehicle must be damageable");
        assert_eq!(h.max, DEFAULT_VEHICLE_HEALTH);
        assert_eq!(h.cur, h.max, "spawns pristine");
        assert!(!h.is_dead());
        assert!(
            world.get::<&mercs2_core::Human>(e).is_err(),
            "a vehicle is not a person"
        );
    }

    /// A car is no vehicle the drive step moves: its actor is the Havok world's. Throttled, steered and
    /// moving, it stays where it is through a second of steps; a tank with the same controls moves (the
    /// control). Its ring records come back from the pump for the car owner's slot, and its controls take
    /// them too; a tank's record does not come back.
    #[test]
    fn a_car_is_not_stepped_and_its_records_come_back() {
        let mut world = World::new();
        let car = spawn_test_car(&mut world, 0x1000, 0.85);
        let tank = lua_surface::spawn_vehicle(
            &mut world,
            Transform::from_translation(Vec3::new(10.0, 0.85, 0.0)),
            Vehicle::new(VehicleClass::Tank, 0x1001),
            ChassisBody::new(30_000.0),
            VehicleControls::default(),
            car_wheels(),
            VehicleTuning::tank_default(),
            VehicleRuntime::new(),
            lua_surface::default_car_seating(),
        );
        for e in [car, tank] {
            let mut c = world.get::<&mut VehicleControls>(e).unwrap();
            c.accel = 1.0;
            c.turn = 0.8;
        }
        world.get::<&mut ChassisBody>(car).unwrap().linvel = Vec3::new(0.0, 0.0, 10.0);
        let at = |w: &World, e| *w.get::<&Transform>(e).unwrap();
        let (car0, tank0) = (at(&world, car), at(&world, tank));
        let ground = FlatGround { y: 0.0 };
        let lut = DonutLut::new();
        for _ in 0..60 {
            drive_step_system(&mut world, &ground, &lut, 1.0 / 60.0);
        }
        assert_eq!(at(&world, car), car0, "the drive step leaves the car where it was");
        assert_ne!(at(&world, tank), tank0, "the drive step moves the tank");
        let mut ring = CommandRing::car();
        let channel = ring.subscribe().unwrap();
        let (to_car, to_tank) = (CommandRecord::new(0x1000, cmd::TURN, 0.25), CommandRecord::new(0x1001, cmd::TURN, 0.5));
        assert!(ring.enqueue(to_car) && ring.enqueue(to_tank));
        assert_eq!(pump_car_ring(&mut world, &mut ring, channel).unwrap(), vec![to_car], "only the car's record comes back");
        assert_eq!((world.get::<&VehicleControls>(car).unwrap().turn, world.get::<&VehicleControls>(tank).unwrap().turn), (-0.25, -0.5));
    }

    // ---- Deliverable 5, test 4: a HandleCommand routes a Turn command ----
    #[test]
    fn handle_command_routes_turn() {
        // Turn id, payload 1.5 -> +0x28 = clamp(-0.0 - 1.5) = -1.
        let mut ctrl = VehicleControls::default();
        let rec = CommandRecord::new(0x4000, cmd::TURN, 1.5);
        assert!(handle_command(VehicleClass::Car, &mut ctrl, false, &rec));
        assert!((ctrl.turn - (-1.0)).abs() < 1e-6, "turn = {}", ctrl.turn);
    }

    // End-to-end: enqueue on the ring, pump, and see the target vehicle's controls updated.
    #[test]
    fn ring_pump_delivers_turn_to_vehicle() {
        let mut world = World::new();
        let e = spawn_test_car(&mut world, 0x5000, 0.8);
        let mut ring = CommandRing::car();
        let channel = ring.subscribe().expect("channel");
        assert!(ring.enqueue(CommandRecord::new(0x5000, cmd::TURN, 0.25)));
        pump_car_ring(&mut world, &mut ring, channel).unwrap();
        let turn = world.get::<&VehicleControls>(e).unwrap().turn;
        assert!((turn - -0.25).abs() < 1e-6, "turn routed to vehicle = {turn}");
        assert!(ring.is_empty());
    }

    // The broadcast ring shows every command once to every subscriber.
    #[test]
    fn ring_broadcasts_to_all_subscribers() {
        let mut ring = CommandRing::car();
        let a = ring.subscribe().unwrap();
        let b = ring.subscribe().unwrap();
        assert_ne!(a, b);
        ring.enqueue(CommandRecord::new(1, cmd::BRAKE, 1.0));
        assert_eq!(ring.drain_channel(a).len(), 1);
        assert_eq!(ring.len(), 1); // still present for b (broadcast)
        assert_eq!(ring.drain_channel(b).len(), 1);
        assert!(ring.is_empty()); // now compacted
    }

    // The tank shares the actor abstraction and yaws by track differential.
    #[test]
    fn tank_turns_in_place_by_differential() {
        let mut world = World::new();
        let e = lua_surface::spawn_vehicle(
            &mut world,
            Transform::from_translation(Vec3::new(0.0, 0.8, 0.0)),
            Vehicle::new(VehicleClass::Tank, 0x6000),
            ChassisBody::new(30_000.0),
            VehicleControls::default(),
            car_wheels(),
            VehicleTuning::tank_default(),
            VehicleRuntime::new(),
            lua_surface::default_car_seating(),
        );
        world.get::<&mut VehicleControls>(e).unwrap().turn = 1.0;
        let ground = FlatGround { y: 0.0 };
        let lut = DonutLut::new();
        let yaw0 = (world.get::<&Transform>(e).unwrap().rotation * Vec3::Z).x;
        for _ in 0..120 {
            drive_step_system(&mut world, &ground, &lut, 1.0 / 60.0);
        }
        let yaw1 = (world.get::<&Transform>(e).unwrap().rotation * Vec3::Z).x;
        assert!(
            (yaw1 - yaw0).abs() > 0.05,
            "tank should yaw in place ({yaw0} -> {yaw1})"
        );
    }

    /// A positive-left Turn record through the car ring and the car handler (which stands in for the
    /// tank's) yaws the tank toward +X, its left.
    #[test]
    fn a_left_turn_record_turns_the_tank_left() {
        let mut world = World::new();
        let e = lua_surface::spawn_vehicle(
            &mut world,
            Transform::from_translation(Vec3::new(0.0, 0.8, 0.0)),
            Vehicle::new(VehicleClass::Tank, 0x6100),
            ChassisBody::new(30_000.0),
            VehicleControls::default(),
            car_wheels(),
            VehicleTuning::tank_default(),
            VehicleRuntime::new(),
            lua_surface::default_car_seating(),
        );
        let mut ring = CommandRing::car();
        let channel = ring.subscribe().unwrap();
        assert!(ring.enqueue(CommandRecord::new(0x6100, cmd::TURN, 1.0)));
        pump_car_ring(&mut world, &mut ring, channel).unwrap();
        let ground = FlatGround { y: 0.0 };
        let lut = DonutLut::new();
        for _ in 0..120 {
            drive_step_system(&mut world, &ground, &lut, 1.0 / 60.0);
        }
        let forward = world.get::<&Transform>(e).unwrap().rotation * Vec3::Z;
        assert!(forward.x > 0.05, "left turns toward +X: {forward:?}");
    }

    // Seat / enter-exit surface (the Vehicle Lua bodies).
    #[test]
    fn enter_and_exit_seats() {
        let mut world = World::new();
        let v = spawn_test_car(&mut world, 0x7000, 0.8);
        let driver = world.spawn((Transform::IDENTITY,));
        let rider = world.spawn((Transform::IDENTITY,));

        assert_eq!(
            lua_surface::enter(&mut world, v, driver, SeatKind::Driver),
            Some(0)
        );
        assert_eq!(lua_surface::get_driver(&world, v), Some(driver));

        lua_surface::enter(&mut world, v, rider, SeatKind::Passenger);
        assert_eq!(lua_surface::get_riders(&world, v).len(), 2);
        assert_eq!(lua_surface::get_from_rider(&world, rider), Some(v));

        assert_eq!(lua_surface::exit(&mut world, driver), Some(v));
        assert_eq!(lua_surface::get_driver(&world, v), None);
    }

    // SetParts toggles a named part and reports state.
    #[test]
    fn set_parts_toggles() {
        let mut world = World::new();
        let v = spawn_test_car(&mut world, 0x7100, 0.8);
        assert!(lua_surface::set_parts(&mut world, v, "LightFront", true));
        assert!(!lua_surface::set_parts(&mut world, v, "LightFront", false));
        let seating = world.get::<&Seating>(v).unwrap();
        assert_eq!(seating.parts, vec![("LightFront".to_string(), false)]);
    }

    // Camera mode follows the ridden vehicle; produces a pose behind + above it.
    #[test]
    fn camera_mode_and_pose_from_ridden_vehicle() {
        let mut world = World::new();
        let v = spawn_test_car(&mut world, 0x8000, 0.8);
        let player = world.spawn((Transform::IDENTITY,));
        assert_eq!(lua_surface::camera_mode(&world, player), CameraMode::OnFoot);
        assert!(lua_surface::vehicle_camera_pose(&world, player, 0.0, 0.0).is_none());

        lua_surface::enter(&mut world, v, player, SeatKind::Driver);
        assert_eq!(lua_surface::camera_mode(&world, player), CameraMode::Car);
        let pose = lua_surface::vehicle_camera_pose(&world, player, 0.0, 0.0).unwrap();
        assert!(pose.position.z < 0.0, "camera should be behind, z={}", pose.position.z);
        assert!(pose.position.y > 0.8, "camera should be above, y={}", pose.position.y);
        assert!(pose.fov > 0.5);
    }

    // The donut sine LUT is a real sine table indexed with the 0x1fff mask.
    #[test]
    fn donut_lut_is_sine() {
        let lut = DonutLut::new();
        assert!(lut.sin(0.0).abs() < 1e-3);
        assert!((lut.sin(std::f32::consts::FRAC_PI_2) - 1.0).abs() < 1e-2);
        assert!((lut.cos(0.0) - 1.0).abs() < 1e-2);
        assert_eq!(lut.sample(0), lut.sample(0x2000)); // mask wraps at 0x2000
    }

    // Forward-axis convention sanity (canonical game space, +Z forward).
    #[test]
    fn forward_axis_is_plus_z() {
        let q = Quat::IDENTITY;
        assert!(((q * Vec3::Z) - Vec3::Z).length() < 1e-6);
    }
}
