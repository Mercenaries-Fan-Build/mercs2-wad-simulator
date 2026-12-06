//! The ECS drive-step system and the command-ring pump — the runtime glue that ties the command
//! transport (`command.rs`) to the drive model (`drive.rs`) over a `hecs::World`.
//!
//! Placement (`vehicle_code_map.md` §1.4): the pump runs in the game layer (idx 4) of the master
//! tick (`FUN_00532f80`, call site `0x004c990c`), just before the vehicle drive step. So a host
//! schedule calls [`pump_car_ring`]/[`pump_boat_heli_ring`] first, then [`drive_step_system`].

use mercs2_core::PhysicsQuery;
use mercs2_core::{Transform, World};

use crate::command::{handle_command, CommandRecord, CommandRing};
use crate::components::{
    ChassisBody, Vehicle, VehicleControls, VehicleRuntime, VehicleTuning, WheelSet,
};
use crate::drive::{DriveSim, TankActor, VehicleActor};
use crate::lut::DonutLut;

/// Advance every simulated vehicle one fixed step. Iterates entities carrying the full drive
/// component set and dispatches by [`Vehicle::class`] to the matching actor (`applyAction`). Wheel
/// rays are grounded on `phys` (the `PhysicsQuery` seam). A [`Dormant`](crate::components::Dormant)
/// vehicle is not stepped, and neither is a car or a bike: its actor is the Havok world's action
/// (`mercs2_engine::havok`, applyAction `0x44DB60`), its commands the car owner's slot `0x437300`
/// ([`pump_car_ring`] hands them over).
pub fn drive_step_system(world: &mut World, phys: &dyn PhysicsQuery, lut: &DonutLut, dt: f32) {
    for (veh, xform, body, ctrl, wheels, tuning, rt) in world
        .query::<(
            &Vehicle,
            &mut Transform,
            &mut ChassisBody,
            &VehicleControls,
            &mut WheelSet,
            &VehicleTuning,
            &mut VehicleRuntime,
        )>()
        .without::<&crate::components::Dormant>()
        .iter()
    {
        let actor: &dyn VehicleActor = match veh.class {
            crate::components::VehicleClass::Tank => &TankActor,
            // A car's and a boat's actor are the Havok world's actions ([`boat_action_system`] for the
            // boat's); a helicopter and a jet have no step here, and their controls are still routed by
            // the pump.
            _ => continue,
        };
        let mut sim = DriveSim {
            xform,
            body,
            ctrl,
            wheels: &mut wheels.0,
            tuning,
            rt,
            phys,
            lut,
        };
        actor.apply_action(&mut sim, dt);
    }
}

/// The four inputs of a boat from its controls (the owner's command handler writes them, actor
/// `+0xF8`–`+0x104`).
fn boat_input(ctrl: &VehicleControls) -> crate::boat::BoatInput {
    crate::boat::BoatInput { throttle: ctrl.boat_throttle, brake: ctrl.boat_brake, turn: ctrl.boat_turn, handbrake: ctrl.boat_handbrake }
}

/// The wake the boat owner's command handler asks for (`0x4357AE`–`0x4357DA`,
/// [`VehicleControls::boat_wake`]): the body of each boat whose controls carry the request is woken
/// (`FUN_008DDA50`: nothing for a body outside the world or in an island marked active) and the
/// request cleared.
pub fn boat_wake_system(world: &mut World, physics: &mut mercs2_physics::hkp::HavokWorld) {
    for (ctrl, havok) in world.query::<(&mut VehicleControls, &crate::boat_havok::BoatHavok)>().iter() {
        if std::mem::take(&mut ctrl.boat_wake) {
            physics.activate(havok.body);
        }
    }
}

/// Each boat's body placed at its entity's transform when the two differ ([`Boat::place`], whether
/// or not the body is in the Havok world yet: a body is placed before it is added).
/// A [`Dormant`](crate::components::Dormant) boat is not touched.
pub fn boat_place_system(world: &mut World, physics: &mut mercs2_physics::hkp::HavokWorld) {
    for (xform, _, havok) in world.query::<(&Transform, &crate::boat::Boat, &crate::boat_havok::BoatHavok)>().without::<&crate::components::Dormant>().iter() {
        crate::boat::Boat::place(physics.motion_mut(havok.body), xform.translation, xform.rotation);
    }
}

/// The pre-step (`FUN_00446BD0`, which the game runs before the Havok world's step) of the boat whose
/// body is `body` in the world `physics`, on the water and terrain of `around`.
///
/// The game's walker `FUN_00416AD0` runs it once per physics substep with the substep time `dt` and
/// the byte `full` = (substep index == 0) (`0x416AD7`–`0x416B0C`), for each boat whose body's link is on
/// its walker list (the body woke and has not slept since; a body taken out of the world while awake
/// keeps its link there), in that list's order: the caller walks the list. A body that is no boat's is
/// an error.
pub fn boat_pre_step_system(world: &mut World, around: &dyn crate::boat::BoatWorld, physics: &mercs2_physics::hkp::HavokWorld, body: usize, dt: f32, full: bool) -> Result<(), String> {
    for (ctrl, boat, havok) in world.query::<(&VehicleControls, &mut crate::boat::Boat, &crate::boat_havok::BoatHavok)>().iter() {
        if havok.body == body {
            return boat.pre_step(physics.motion(havok.body), &boat_input(ctrl), around, dt, full);
        }
    }
    Err(format!("the walker reaches the boat pre-step of entity {body}, which is no boat's body with controls"))
}

/// The world's action `action` applied on the step `info`, when it is a boat's
/// ([`BoatHavok::apply_action`](crate::boat_havok::BoatHavok::apply_action)): whether it was. A boat
/// whose action the world applies and that has no controls is an error naming it.
pub fn boat_action_system(world: &mut World, physics: &mut mercs2_physics::hkp::HavokWorld, action: usize, info: &mercs2_physics::hkp::StepInfo) -> Result<bool, String> {
    for (ctrl, boat, havok) in world.query::<(Option<&VehicleControls>, &mut crate::boat::Boat, &crate::boat_havok::BoatHavok)>().iter() {
        if havok.action != action {
            continue;
        }
        let ctrl = ctrl.ok_or_else(|| format!("the Havok world applies the action {action} of the boat on body {}, which has no VehicleControls", havok.body))?;
        havok.apply_action(boat, &boat_input(ctrl), physics, info)?;
        return Ok(true);
    }
    Ok(false)
}

/// Each boat's `Transform` set from its body, for the boats whose body is in the world `physics`:
/// the entity's transform is the body's after a step.
pub fn boat_transform_system(world: &mut World, physics: &mercs2_physics::hkp::HavokWorld) {
    for (xform, _, havok) in world.query::<(&mut Transform, &crate::boat::Boat, &crate::boat_havok::BoatHavok)>().without::<&crate::components::Dormant>().iter() {
        if physics.entities.bodies[havok.body].in_world() {
            (xform.translation, xform.rotation) = physics.motion(havok.body).transform();
        }
    }
}

/// Drain `channel` of a control ring and dispatch every record to its target vehicle's
/// [`VehicleControls`] via the per-class `HandleCommand` switch (`FUN_00532f80` → `FUN_00437300`/…).
/// Records whose target handle matches no vehicle are dropped (as the exe does). The car handler
/// reads the car's regime from its [`VehicleRuntime`]; a car-ring vehicle without one is an error.
/// The records whose target is a car or a bike are also handed back, in order, for the car owner's
/// slot `0x437300` (the drive object a car's [`VehicleControls`] stood in for); its controls still
/// take them, for the seated rider's steering, which stands in for the ring's other subscriber
/// `0x5402B0`.
fn pump_ring(world: &mut World, ring: &mut CommandRing, channel: u8) -> Result<Vec<CommandRecord>, String> {
    let records = ring.drain_channel(channel);
    let mut cars = Vec::new();
    for rec in records {
        for (veh, ctrl, rt) in world.query::<(&Vehicle, &mut VehicleControls, Option<&VehicleRuntime>)>().iter() {
            if veh.handle != rec.target {
                continue;
            }
            if veh.class == crate::components::VehicleClass::Boat && rec.id == crate::command::cmd::POSITION_PING {
                return Err(format!("boat 0x{:08X} is sent command 0x{:08X}: the boat owner's handler FUN_00435790 sets the body upright at its heading and 3.0 higher for it (0x43582A-0x435931), which is not ported", veh.handle, rec.id));
            }
            let reverse = match (veh.class.uses_car_ring(), rt) {
                (true, Some(rt)) => rt.reverse,
                (true, None) => return Err(format!("vehicle 0x{:08X} ({:?}) has controls but no VehicleRuntime", veh.handle, veh.class)),
                (false, _) => false,
            };
            handle_command(veh.class, ctrl, reverse, &rec);
            if matches!(veh.class, crate::components::VehicleClass::Car | crate::components::VehicleClass::Bike) {
                cars.push(rec);
            }
        }
    }
    Ok(cars)
}

/// Pump the car/tank control ring (`0x011C0230`) for the drive model's subscriber channel: the records
/// whose target is a car or a bike come back for the car owner's slot `0x437300`, in order.
pub fn pump_car_ring(world: &mut World, ring: &mut CommandRing, channel: u8) -> Result<Vec<CommandRecord>, String> {
    pump_ring(world, ring, channel)
}

/// The rings a car's record is not read off: one that comes is an error naming the ring.
fn no_car_records(ring: &str, cars: Vec<CommandRecord>) -> Result<(), String> {
    match cars.first() {
        None => Ok(()),
        Some(rec) => Err(format!("car 0x{:08X} is sent command 0x{:08X} on the {ring} ring: what its owner's slot does with a record from that ring is not read", rec.target, rec.id)),
    }
}

/// Pump the boat control ring (`0x011C2478`).
pub fn pump_boat_heli_ring(world: &mut World, ring: &mut CommandRing, channel: u8) -> Result<(), String> {
    no_car_records("boat", pump_ring(world, ring, channel)?)
}

/// Pump the helicopter control ring (`0x011BF450`).
pub fn pump_helicopter_ring(world: &mut World, ring: &mut CommandRing, channel: u8) -> Result<(), String> {
    no_car_records("helicopter", pump_ring(world, ring, channel)?)
}
