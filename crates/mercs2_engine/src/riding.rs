//! Riders in their seats, and vehicles in the scene.
//!
//! The script host's seat map says who sits in what and in which seat type
//! ([`GameScriptHost::seated`](crate::script_host::GameScriptHost::seated)). Each fixed step
//! [`seat_riders`] puts every rider whose vehicle is built at its seat's node, and
//! [`scene_follows_vehicles`] writes each moved vehicle's transform to its SceneObject row, which
//! re-cells it in the hibernation grid.
//!
//! A seated rider's SceneObject is its vehicle's at the seat's node: in the capture
//! `20261103_new-game-first-mission-start` the hero's row is the opening boat's moved to the boat
//! model's node `0xD6EBE292`, the `HardPoint` of the boat's driver `SeatLink`, with the boat's
//! rotation, and the boat carries a `RuntimePhysicalLink` from that node to the hero.

use mercs2_core::{GuidMap, Transform, World};

use crate::vehicle::components::{Seats, Vehicle};

/// The water the Havok world's actions sample: the water mechanism's waterline queries
/// (`mercs2_water::waterline`).
pub struct Waters<'a> {
    pub water: &'a crate::water_sim::WaterWorld,
}

/// What a boat's pre-step samples (`mercs2_vehicle::boat::BoatWorld`): the waterline query of `water`,
/// and the ground query `FUN_004423A0` through the terrain cells of the Havok world (`terrain`'s cell
/// table, `crate::havok::HavokGame::ground`). Its contacts are the Havok world's (`crate::havok`).
pub struct BoatAround<'a, W: mercs2_physics::hkp::buoyancy::BuoyancyWater + ?Sized> {
    pub water: &'a W,
    pub terrain: &'a crate::havok::HavokGame,
    pub world: &'a mercs2_physics::hkp::HavokWorld,
}

impl<W: mercs2_physics::hkp::buoyancy::BuoyancyWater + ?Sized> crate::vehicle::boat::BoatWorld for BoatAround<'_, W> {
    /// `FUN_00480440` with flag 1 (the boat's call sites `0x446EA5` and `0x447729`): the query the
    /// buoyancy actions make.
    fn water(&self, point: [f32; 3]) -> Option<f32> {
        self.water.full(point)
    }

    fn ground(&self, x: f32, z: f32) -> Result<crate::vehicle::boat::GroundAnswer, String> {
        self.terrain.ground(self.world, x, z)
    }
}

/// The buoyancy actions' two waterline queries are the water mechanism's
/// (`mercs2_water::waterline`): `FUN_00480440` with flag 1 and `FUN_004803A0`.
impl mercs2_physics::hkp::buoyancy::BuoyancyWater for Waters<'_> {
    fn full(&self, point: [f32; 3]) -> Option<f32> {
        match self.water.waterline().query_full(point) {
            (true, height) => Some(height.expect("FUN_00480440 answers true with the height written")),
            (false, _) => None,
        }
    }

    fn first(&self, point: [f32; 3]) -> Option<f32> {
        match self.water.waterline().query_first(point) {
            (true, height) => Some(height.expect("FUN_004803A0 answers true with the height written")),
            (false, _) => None,
        }
    }
}

/// Put each seated rider at its seat. `seated` is `(rider, vehicle, seat type)`. A pair whose rider
/// or vehicle has no entity yet is left for a later step. An error for a built vehicle that has no
/// seat of the type, or whose model lacks the seat's node.
///
/// The link solve (`0x4FC470`) also writes a rider's RuntimeSceneObject record when it has one
/// (`test ebx,ebx` at `0x4FCA33`; `0x4FCAAB`–`0x4FCAF1`): position, rotation, and the counter as
/// `max(record, solve) + 1`. The solve's counter (`[esp+0x24]`, from the vehicle frame's at
/// `0x4FC9EE`–`0x4FCA2F`) is not ported, so a rider with a record is an error.
pub fn seat_riders(world: &mut World, guids: &mut GuidMap, seated: &[(u64, u64, String)]) -> Result<(), String> {
    for (rider, vehicle, kind) in seated {
        let key = |guid: u64| u32::try_from(guid).map_err(|_| format!("seat of 0x{rider:X} in 0x{vehicle:X}: 0x{guid:X} is not an entity key"));
        let (rider_key, vehicle_key) = (key(*rider)?, key(*vehicle)?);
        let (Some(rider_e), Some(vehicle_e)) = (guids.entity_of(rider_key), guids.entity_of(vehicle_key)) else { continue };
        let at = *world.get::<&Transform>(vehicle_e).map_err(|_| format!("vehicle 0x{vehicle_key:08X} has no Transform"))?;
        let (translation, rotation) = {
            let seats = world
                .get::<&Seats>(vehicle_e)
                .map_err(|_| format!("0x{rider_key:08X} is seated in 0x{vehicle_key:08X}, whose template has no SeatLink"))?;
            let node = seats
                .of_type(kind)
                .ok_or_else(|| format!("0x{rider_key:08X} is seated in 0x{vehicle_key:08X}, which has no seat of type {kind:?}"))?;
            node.local.ok_or_else(|| {
                format!("0x{rider_key:08X} is seated in 0x{vehicle_key:08X}, whose model has no node 0x{:08X}", node.seat.hard_point)
            })?
        };
        let (pos, quat) = (at.translation + at.rotation * translation, at.rotation * rotation);
        let mut t = world.get::<&mut Transform>(rider_e).map_err(|_| format!("rider 0x{rider_key:08X} has no Transform"))?;
        if t.translation != pos || t.rotation != quat {
            t.translation = pos;
            t.rotation = quat;
            // The link solve writes a rider's row in place (`0x4FCA33`..`0x4FCAA4`), which the physics
            // listener `0x434EA0` does not hear: the rider's actor takes the solve's float transform
            // (`crate::locomotion::seated_humans_follow_rows`).
            guids.set_transform_skipping_physics(rider_key, pos.to_array(), quat.to_array());
        }
        if guids.runtime_scene(rider_key).is_some() {
            return Err(format!(
                "rider 0x{rider_key:08X} has a RuntimeSceneObject record: the link solve's write of it (0x4FCAAB..0x4FCAF1) needs the solve's counter [esp+0x24] (0x4FC9EE..0x4FCA2F), which is not ported"
            ));
        }
    }
    Ok(())
}

/// Where a rider is, as its physics actor needs it ([`crate::locomotion::Riding`]): on foot for
/// `None`, else the `SeatParameters` flags of the seat of type `kind` of `vehicle`, read from the
/// vehicle's template, so a vehicle with no entity yet (a `Pg.Spawn` of this pump, a placed one
/// asleep) answers as a built one. The exe reads the seat object's own `SeatParameters` through
/// its SceneObject `+0x14` template (`0x53A55C`–`0x53A592`: `0x648D80` on `0xDF8458`, then
/// `0x5857E0` on `0x17BD808`); here the seat's template is its vehicle template's `SeatLink`
/// record's, the records [`Seats`] are built from for the template the vehicle's SceneObject row
/// names (`game_world.rs` `attach_seats` with the row's `o.parent`, the `Pg.Spawn` row's template).
/// `templates` is [`StreamingWorld::template_seats`](crate::game_world::StreamingWorld::template_seats).
/// A vehicle without a SceneObject row, whose template has no `SeatLink` or no seat of the type,
/// is an error.
pub fn riding_of(
    guids: &GuidMap,
    templates: &std::collections::BTreeMap<u32, Vec<mercs2_formats::seat_link::Seat>>,
    seat: Option<(u64, &str)>,
) -> Result<crate::locomotion::Riding, String> {
    let Some((vehicle, kind)) = seat else { return Ok(crate::locomotion::Riding::OnFoot) };
    Ok(crate::locomotion::Riding::Seated(seat_in(guids, templates, vehicle, kind)?.1.flags))
}

/// The vehicle's entity key and the seat of type `kind` of its template ([`riding_of`]'s lookup).
fn seat_in<'a>(
    guids: &GuidMap,
    templates: &'a std::collections::BTreeMap<u32, Vec<mercs2_formats::seat_link::Seat>>,
    vehicle: u64,
    kind: &str,
) -> Result<(u32, &'a mercs2_formats::seat_link::Seat), String> {
    let key = u32::try_from(vehicle).map_err(|_| format!("seat in 0x{vehicle:X}: not an entity key"))?;
    let template = guids.scene(key).ok_or_else(|| format!("a rider's seat is in 0x{key:08X}, which has no SceneObject row"))?.template;
    let seats = templates
        .get(&template)
        .ok_or_else(|| format!("a rider is seated in 0x{key:08X}, whose template 0x{template:08X} has no SeatLink"))?;
    let seat = mercs2_formats::seat_link::seat_of_type(seats, kind)
        .ok_or_else(|| format!("a rider is seated in 0x{key:08X}, whose template 0x{template:08X} has no seat of type {kind:?}"))?;
    Ok((key, seat))
}

/// What the agent constructor's `FUN_822BB608` reads of a rider's seat: the vehicle (`inner + 0x39C`) and the
/// controller its seat carries, tested in the exe's order `ControllerCar`, `ControllerTank`,
/// `ControllerHelicopter`, `ControllerBoat` on the seat object (here the seat template's
/// [`mercs2_formats::seat_link::Seat::controller`]). `None` on foot.
///
/// STAND-IN: a seat with none of the four is kind 7 in the exe when a `ControllerWeapon` record of the seat
/// has word 1 equal to word 0 of a `Turret` record of the vehicle, else kind 6; the port holds neither
/// record, and gives [`SeatController::Other`](crate::ai::SeatController::Other) (kind 6) for both.
pub fn seat_controller(
    guids: &GuidMap,
    templates: &std::collections::BTreeMap<u32, Vec<mercs2_formats::seat_link::Seat>>,
    seat: Option<(u64, &str)>,
) -> Result<Option<(u32, crate::ai::SeatController)>, String> {
    use crate::ai::SeatController;
    let Some((vehicle, kind)) = seat else { return Ok(None) };
    let (key, seat) = seat_in(guids, templates, vehicle, kind)?;
    let controller = match seat.controller {
        Some("ControllerCar") => SeatController::Car,
        Some("ControllerTank") => SeatController::Tank,
        Some("ControllerHelicopter") => SeatController::Helicopter,
        Some("ControllerBoat") => SeatController::Boat,
        _ => SeatController::Other,
    };
    Ok(Some((key, controller)))
}

/// What the readiness check `FUN_822FACE8` reads of `rider`'s seat
/// ([`crate::locomotion::ai_agent_readiness`]): `None` on foot, else the vehicle its seat is in (the
/// port's seat map holds the vehicle where the exe's RiderLink holds a seat object whose SeatLink names
/// the vehicle) and whether the rider carries the label [`crate::locomotion::VEHICLE_LABEL`]. A seat
/// in an object that is not an entity key is an error.
pub fn seated_in(host: &crate::script_host::GameScriptHost, rider: u32) -> Result<Option<crate::locomotion::SeatedIn>, String> {
    let Some((vehicle, _)) = host.seat_of(u64::from(rider)) else { return Ok(None) };
    let vehicle = u32::try_from(vehicle).map_err(|_| format!("0x{rider:08X} is seated in 0x{vehicle:X}, which is not an entity key"))?;
    Ok(Some(crate::locomotion::SeatedIn { vehicle, vehicle_label: host.has_label_hash(u64::from(rider), crate::locomotion::VEHICLE_LABEL) }))
}

/// The seat changes the script host's bindings made (`GameScriptHost::take_seat_changes`), applied
/// in their order to the riders' physics actors ([`crate::locomotion::change_seat`]), each side's
/// seat read by [`riding_of`] from `templates`. A rider without a physics actor is left as the exe
/// leaves it (each seat path finds no PhysicsActor of kind 1).
pub fn apply_seat_changes(
    world: &mut World,
    guids: &GuidMap,
    templates: &std::collections::BTreeMap<u32, Vec<mercs2_formats::seat_link::Seat>>,
    game: &mut crate::havok::HavokGame,
    havok: &mut mercs2_physics::hkp::HavokWorld,
    changes: &[crate::script_host::SeatChange],
) -> Result<(), String> {
    for c in changes {
        let Ok(key) = u32::try_from(c.rider) else { continue };
        let Some(e) = guids.entity_of(key) else { continue };
        if world.get::<&mercs2_physics::hkp::character::HumanPhysicsActor>(e).is_err() {
            continue;
        }
        let side = |s: &Option<(u64, String)>| riding_of(guids, templates, s.as_ref().map(|(v, k)| (*v, k.as_str())));
        let (from, to) = (side(&c.from)?, side(&c.to)?);
        crate::locomotion::change_seat(world, game, havok, e, from, to)?;
    }
    Ok(())
}

/// A driver's steering state: what each Turn command (`0x3483DBF1`) posts to its vehicle's driver
/// (`FUN_005402B0` on the car ring, `FUN_00540370` on the boat ring → `FUN_00535590`). Each state
/// plays its own looping clip; `Zero` is the `InVehicle` stance's `Idle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Steer {
    Zero,
    Left45,
    Left90,
    Right45,
    Right90,
}

impl Steer {
    /// The state a Turn command's value `v` posts (`FUN_00535590`, the discrete branch; bounds
    /// `[0xBEAF2C]` −0.8, `[0xB984B8]` −0.1, `[0xB92B58]` 0.1, `[0xB9852C]` 0.8): exactly −0.1 is
    /// `Zero` and exactly 0.8 is `Left45`.
    pub fn of_turn(v: f32) -> Steer {
        if v < -0.8 {
            Steer::Right90
        } else if v < -0.1 {
            Steer::Right45
        } else if v <= 0.1 {
            Steer::Zero
        } else if v <= 0.8 {
            Steer::Left45
        } else {
            Steer::Left90
        }
    }

    /// The `InVehicle` Action of the state.
    pub fn action(self) -> u32 {
        use mercs2_formats::anim_select as s;
        match self {
            Steer::Zero => s::ACTION_IDLE,
            Steer::Left45 => s::ACTION_STEER_LEFT_45,
            Steer::Left90 => s::ACTION_STEER_LEFT_90,
            Steer::Right45 => s::ACTION_STEER_RIGHT_45,
            Steer::Right90 => s::ACTION_STEER_RIGHT_90,
        }
    }

    pub const ALL: [Steer; 5] = [Steer::Zero, Steer::Left45, Steer::Left90, Steer::Right45, Steer::Right90];
}

/// Whether a vehicle's driver steers by `SteerSweep` — one clip scrubbed to the steering angle —
/// and not by the [`Steer`] states. On the boat ring (`0x005403D5`–`0x005403FE`): `VehicleClass`
/// `Jetski`, or `VehicleName` `Dinghy`, `0xCDB2EC38`, `swamp` or `Turbosquid`. On the car ring:
/// `VehicleClass` `Motorcycle`. Each also tests its physics actor's type (10 and 2), which is
/// taken here as the ring the vehicle's class is on.
pub fn steers_by_sweep(vehicle: mercs2_formats::anim_select::VehicleAnimIdentity, class: crate::vehicle::VehicleClass) -> bool {
    use crate::vehicle::VehicleClass;
    const JETSKI: u32 = 0x2318_B429;
    const MOTORCYCLE: u32 = 0xA14A_4912;
    const SWEEP_BOATS: [u32; 4] = [0x6A77_E320, 0xCDB2_EC38, 0xC49E_3E3F, 0x072C_3307];
    match class {
        VehicleClass::Boat => vehicle.class == JETSKI || SWEEP_BOATS.contains(&vehicle.name),
        VehicleClass::Bike => vehicle.class == MOTORCYCLE,
        _ => false,
    }
}

/// What a rider plays in one seat, per [`Steer`] state (`Zero` is the `InVehicle` stance's `Idle`),
/// in [`Steer::ALL`]'s order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeatedClips(pub [crate::game_world::SeatedNode; 5]);

impl SeatedClips {
    /// The states of the seat named `seat_name` in a vehicle of template `vehicle`
    /// ([`HumanAnimData::seated`](crate::game_world::HumanAnimData::seated)).
    pub fn of_seat(anim: &crate::game_world::HumanAnimData, vehicle: u32, seat_name: u32) -> Result<SeatedClips, String> {
        let mut nodes = [crate::game_world::SeatedNode::Locomotion; 5];
        for (node, steer) in nodes.iter_mut().zip(Steer::ALL) {
            *node = anim.seated(vehicle, seat_name, steer.action())?;
        }
        Ok(SeatedClips(nodes))
    }

    /// What a steering state plays.
    pub fn node(&self, steer: Steer) -> crate::game_world::SeatedNode {
        self.0[Steer::ALL.iter().position(|&s| s == steer).expect("every state is in ALL")]
    }

    /// The clip a steering state loops. `None` for a state that plays anything else: a clip that
    /// plays once, the lookup's placeholder (a clip no animgroup holds), a composite node, or the
    /// stance's locomotion.
    pub fn clip(&self, steer: Steer) -> Option<u32> {
        match self.node(steer) {
            crate::game_world::SeatedNode::Clip { clip, looping: true } if clip != mercs2_formats::anim_select::PLACEHOLDER_CLIP => Some(clip),
            _ => None,
        }
    }

    /// Every clip a state of the seat loops.
    pub fn all(&self) -> Vec<u32> {
        Steer::ALL.iter().filter_map(|&s| self.clip(s)).collect()
    }
}

/// SetTransform for every vehicle the drive step moved: its SceneObject row takes its entity's
/// transform, which queues the grid re-cell (`0x518140`).
pub fn scene_follows_vehicles(world: &World, guids: &mut GuidMap) {
    for (e, _, t) in world.query::<(mercs2_core::Entity, &Vehicle, &Transform)>().iter() {
        let Some(key) = guids.key_of(e) else { continue };
        let (pos, quat) = (t.translation.to_array(), t.rotation.to_array());
        if guids.scene(key).is_some_and(|row| row.pos != pos || row.quat != quat) {
            guids.set_transform(key, pos, quat);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vehicle::components::SeatNode;
    use mercs2_core::glam::{Quat, Vec3};
    use mercs2_core::SceneRow;
    use mercs2_formats::seat_link::{Seat, SeatFlags};

    fn seat(driver: bool, local: Option<(Vec3, Quat)>) -> SeatNode {
        let flags = SeatFlags { driver, gunner: false, cargo: false, player_usable: true, rider_vulnerable: false };
        SeatNode { seat: Seat { template: 0x8000_0001, hard_point: 0xD6EB_E292, name: 0, flags: Some(flags), controller: None }, local }
    }

    fn row(pos: [f32; 3]) -> SceneRow {
        SceneRow { pos, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 }
    }

    /// The capture's numbers: the boat at its origin with its yaw, the driver's node at
    /// (-0.65, 0, -2), the hero's row 1.768 west and 1.139 south of the boat's.
    #[test]
    fn a_rider_sits_at_its_seats_node() {
        let mut world = World::new();
        let mut guids = GuidMap::new();
        let boat_at = Transform {
            translation: Vec3::new(-1726.966_43, -36.356_97, 2068.790_77),
            rotation: Quat::from_xyzw(0.000_78, 0.335_51, 0.005_25, 0.942_02).normalize(),
            scale: Vec3::ONE,
        };
        let boat = world.spawn((boat_at, Seats(vec![seat(false, None), seat(true, Some((Vec3::new(-0.65, 0.0, -2.0), Quat::IDENTITY)))])));
        let hero = world.spawn((Transform::IDENTITY,));
        guids.bind(0x000B_378F, boat);
        guids.bind(0x4000_4E98, hero);
        guids.set_scene(0x4000_4E98, row([0.0; 3]));
        seat_riders(&mut world, &mut guids, &[(0x4000_4E98, 0x000B_378F, "d".to_string())]).unwrap();
        let t = *world.get::<&Transform>(hero).unwrap();
        let retail = Vec3::new(-1728.734_38, -36.367_84, 2067.651_86);
        assert!(t.translation.distance(retail) < 0.01, "{:?} against the capture's {retail:?}", t.translation);
        assert_eq!(t.rotation, boat_at.rotation);
        assert_eq!(guids.scene(0x4000_4E98).unwrap().pos, t.translation.to_array());
        assert_eq!(guids.take_moved(), vec![0x4000_4E98]);
        assert!(guids.take_transform_writes().is_empty(), "the physics listener does not hear the link solve's write");
        // A second step moves nothing.
        seat_riders(&mut world, &mut guids, &[(0x4000_4E98, 0x000B_378F, "d".to_string())]).unwrap();
        assert!(guids.take_moved().is_empty());
        // A rider with a RuntimeSceneObject record: the solve's write of it needs its counter, not ported.
        let rec = mercs2_core::RuntimeSceneObject {
            pos: [0.0; 3],
            stamp: 1,
            quat: [0.0, 0.0, 0.0, 1.0],
            wake_radius: 0,
            model_instance: 0,
            render_object: 0,
            render_countdown: 0,
        };
        guids.insert_runtime_scene(0x4000_4E98, rec);
        let err = seat_riders(&mut world, &mut guids, &[(0x4000_4E98, 0x000B_378F, "d".to_string())]).unwrap_err();
        assert!(err.contains("0x4FCAAB") && err.contains("[esp+0x24]"), "{err}");
    }

    /// `FUN_00535590`'s bands, with the two boundaries its compare order fixes.
    #[test]
    fn a_turn_value_picks_its_steering_state() {
        for (v, want) in [
            (-1.0, Steer::Right90),
            (-0.800_01, Steer::Right90),
            (-0.8, Steer::Right45),
            (-0.100_01, Steer::Right45),
            (-0.1, Steer::Zero),
            (0.0, Steer::Zero),
            (0.1, Steer::Zero),
            (0.100_01, Steer::Left45),
            (0.8, Steer::Left45),
            (0.800_01, Steer::Left90),
            (1.0, Steer::Left90),
        ] {
            assert_eq!(Steer::of_turn(v), want, "{v}");
        }
    }

    #[test]
    fn a_seats_clip_follows_the_steering_state() {
        use crate::game_world::SeatedNode;
        use mercs2_formats::anim_select::PLACEHOLDER_CLIP;
        let looped = |clip| SeatedNode::Clip { clip, looping: true };
        let steering = SeatedClips([looped(1), looped(2), looped(3), looped(4), looped(5)]);
        assert_eq!(Steer::ALL.map(|s| steering.clip(s)), [Some(1), Some(2), Some(3), Some(4), Some(5)]);
        assert_eq!(steering.all(), vec![1, 2, 3, 4, 5]);
        // A state the lookup has no row for, one that plays once, a composite node and the
        // stance's locomotion are not clips to loop.
        let partial = SeatedClips([
            looped(7),
            looped(PLACEHOLDER_CLIP),
            SeatedNode::Clip { clip: 8, looping: false },
            SeatedNode::Composite(0xE22B_6FE7),
            SeatedNode::Locomotion,
        ]);
        assert_eq!(Steer::ALL.map(|s| partial.clip(s)), [Some(7), None, None, None, None]);
        assert_eq!(partial.node(Steer::Right45), SeatedNode::Composite(0xE22B_6FE7));
        assert_eq!(partial.all(), vec![7]);
    }

    /// The Speed Boat (`Boat`, `Cigarette`) steers by state; a dinghy and a jet ski sweep, and so
    /// does a motorcycle on the car ring.
    #[test]
    fn the_sweep_vehicles_are_the_executables() {
        use crate::vehicle::VehicleClass;
        use mercs2_formats::anim_select::VehicleAnimIdentity;
        use mercs2_formats::hash::pandemic_hash_m2 as h;
        let id = |class: &str, name: &str| VehicleAnimIdentity { class: h(class), name: h(name) };
        assert!(!steers_by_sweep(id("Boat", "Cigarette"), VehicleClass::Boat));
        assert!(steers_by_sweep(id("Boat", "Dinghy"), VehicleClass::Boat));
        assert!(steers_by_sweep(id("Boat", "swamp"), VehicleClass::Boat));
        assert!(steers_by_sweep(id("Boat", "Turbosquid"), VehicleClass::Boat));
        assert!(steers_by_sweep(id("Jetski", "anything"), VehicleClass::Boat));
        assert!(steers_by_sweep(id("Motorcycle", "anything"), VehicleClass::Bike));
        assert!(!steers_by_sweep(id("Motorcycle", "anything"), VehicleClass::Car));
        assert!(!steers_by_sweep(id("Jetski", "anything"), VehicleClass::Helicopter));
    }

    #[test]
    fn a_seat_that_cannot_be_found_is_an_error() {
        let mut world = World::new();
        let mut guids = GuidMap::new();
        let boat = world.spawn((Transform::IDENTITY, Seats(vec![seat(true, None)])));
        let hero = world.spawn((Transform::IDENTITY,));
        guids.bind(1, boat);
        guids.bind(2, hero);
        let mut err = |kind: &str| seat_riders(&mut world, &mut guids, &[(2, 1, kind.to_string())]).unwrap_err();
        let (no_seat, no_node) = (err("g"), err("d"));
        assert!(no_seat.contains("no seat of type \"g\""), "{no_seat}");
        assert!(no_node.contains("no node 0xD6EBE292"), "{no_node}");
        // A vehicle that is not built is not an error: the rider is seated when it is.
        seat_riders(&mut world, &mut guids, &[(2, 99, "d".to_string())]).unwrap();
    }

    /// A rider's seat is read from its vehicle's template through the vehicle's SceneObject row, with
    /// or without an entity; a vehicle with no row, a template with no seats and a seat type the
    /// template lacks are errors.
    #[test]
    fn a_riders_seat_is_its_vehicle_templates() {
        use crate::locomotion::Riding;
        let mut guids = GuidMap::new();
        let driver = seat(true, None).seat;
        let templates = std::collections::BTreeMap::from([(0x8000_6A22, vec![driver.clone()])]);
        guids.set_scene(0x4000_0002, SceneRow { template: 0x8000_6A22, ..row([0.0; 3]) });
        guids.set_scene(0x4000_0003, SceneRow { template: 0x8000_0009, ..row([0.0; 3]) });
        assert_eq!(riding_of(&guids, &templates, None).unwrap(), Riding::OnFoot);
        assert_eq!(riding_of(&guids, &templates, Some((0x4000_0002, "D"))).unwrap(), Riding::Seated(driver.flags));
        let err = |v: u64, kind: &str| riding_of(&guids, &templates, Some((v, kind))).unwrap_err();
        assert!(err(0x4000_0002, "g").contains("no seat of type \"g\""));
        assert!(err(0x4000_0003, "d").contains("0x80000009 has no SeatLink"));
        assert!(err(0x4000_0004, "d").contains("no SceneObject row"));
    }

    #[test]
    fn a_moved_vehicles_row_follows_it() {
        let mut world = World::new();
        let mut guids = GuidMap::new();
        let car = world.spawn((Transform::IDENTITY, Vehicle::new(crate::vehicle::VehicleClass::Car, 7)));
        guids.bind(7, car);
        guids.set_scene(7, row([0.0; 3]));
        scene_follows_vehicles(&world, &mut guids);
        assert!(guids.take_moved().is_empty(), "a vehicle at its row is not re-celled");
        world.get::<&mut Transform>(car).unwrap().translation = Vec3::new(5.0, 0.0, 0.0);
        scene_follows_vehicles(&world, &mut guids);
        assert_eq!(guids.take_moved(), vec![7]);
        assert_eq!(guids.scene(7).unwrap().pos, [5.0, 0.0, 0.0]);
    }
}
