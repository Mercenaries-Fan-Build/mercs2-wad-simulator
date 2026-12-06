//! Riders in their seats, and vehicles in the scene.
//!
//! The script host's seat map says who sits in what and in which seat type
//! ([`GameScriptHost::seated`](crate::script_host::GameScriptHost::seated)). Each fixed step
//! [`scene_follows_vehicles`] writes each moved vehicle's transform to its SceneObject row, which
//! re-cells it in the hibernation grid.
//!
//! A seated rider is a `RuntimePhysicalLink` child of its vehicle, hung at its seat's hardpoint
//! ([`StreamingWorld::seat_link`](crate::game_world::StreamingWorld::seat_link)), and the link solve
//! places it ([`crate::link_tree`]): in the capture `20261103_new-game-first-mission-start` the
//! boat carries a row from its node `0xD6EBE292`, the `HardPoint` of its driver `SeatLink`, to the
//! hero, and the hero's row and record are the solve's (`handoff/parity/ws-weapons35/explore_0x0.txt`).

use mercs2_core::{GuidMap, Transform, World};

use crate::vehicle::components::Vehicle;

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

/// Where a rider is, as its physics actor needs it ([`crate::locomotion::Riding`]): on foot for
/// `None`, else the `SeatParameters` flags of the seat of type `kind` of `vehicle`, read from the
/// vehicle's template, so a vehicle with no entity yet (a `Pg.Spawn` of this pump, a placed one
/// asleep) answers as a built one. The exe reads the seat object's own `SeatParameters` through
/// its SceneObject `+0x14` template (`0x53A55C`–`0x53A592`: `0x648D80` on `0xDF8458`, then
/// `0x5857E0` on `0x17BD808`); here the seat's template is its vehicle template's `SeatLink`
/// record's, the records [`Seats`](crate::vehicle::components::Seats) are built from for the template the vehicle's SceneObject row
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
        let left = if c.from != c.to { side(&c.from)? } else { crate::locomotion::Riding::OnFoot };
        crate::locomotion::change_seat(world, game, havok, e, left, side(&c.to)?)?;
    }
    Ok(())
}

/// One drain of the seat changes `host`'s bindings made since the last drain, in their order: each
/// change's seat link `RuntimePhysicalLink` row first
/// ([`StreamingWorld::seat_change`](crate::game_world::StreamingWorld::seat_change), `FUN_00534A50`) with the
/// link events its leave and its seat complete post ([`crate::havok::HavokGame::post_seat_events`]), then the
/// riders' physics actors ([`apply_seat_changes`]) with the seats of the streaming world attached to `host`.
/// Answers how many changes it applied; changes with no streaming world attached are an error.
pub fn drain_seat_changes(
    host: &std::cell::RefCell<crate::script_host::GameScriptHost>,
    world: &std::cell::RefCell<World>,
    guids: &std::cell::RefCell<GuidMap>,
    game: &mut crate::havok::HavokGame,
    havok: &mut mercs2_physics::hkp::HavokWorld,
) -> Result<usize, String> {
    let changes = host.borrow_mut().take_seat_changes();
    if changes.is_empty() {
        return Ok(0);
    }
    let stream = host.borrow().stream().ok_or_else(|| format!("{} seat changes and no streaming world attached", changes.len()))?;
    for c in &changes {
        stream.borrow_mut().seat_change(c)?;
        game.post_seat_events(c)?;
    }
    let templates = stream.borrow();
    apply_seat_changes(&mut world.borrow_mut(), &guids.borrow(), templates.template_seats(), game, havok, &changes)?;
    Ok(changes.len())
}

/// What the seat pump's switch `0x53F110` did with one link event ([`seat_link_event`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatArm {
    /// A kind no arm takes (the table `0x53F288`'s index 5, or above 0x10: `0x53F26A`), or kind 0 with no RTHuman
    /// record for the object (`0x53F140`) or one whose `+0x3C` holds bit `0x1000` or `0x40` (`0x53F16C`, `0x53F174`).
    Nothing,
    /// An arm whose callee is not ported: it LOGGED one line and did nothing else.
    Logged(u32),
}

/// The seat pump `0x532F80`'s first loop (called from the master tick at `0x4C990C`): its link events from the
/// queue `0x11CA560`, sixteen a pop (`0x532F94`, handle `[0xD6CB70]`) until a pop answers 0 (`0x532FD7`), each to
/// the switch `0x53F110` ([`seat_link_event`]) in order. The pump's other loops (`0x4CEBA0` → `0x53F400`, `0x4B2230`
/// → `0x53F6A0`, the car / boat rings `0x40EA90` / `0x40EC20`, `0x406780` → `0x53F2A0`) are other queues: the rings'
/// are the port's [`crate::gameplay::GameplaySystems`] pump, the rest are not ported. `world` and `guids` answer the
/// RTHuman lookups. Answers the events it took.
///
/// The master tick runs it after the owner updates (`0x4C98AA`) and before the physics pump's second call
/// (`0x4C9C5B`); the port runs it after the whole Havok step (DEPARTURE, listed in the support inventory: no
/// ported reader of the queue sees the other's work, as each takes its own copy of an event).
pub fn seat_pump(game: &mut crate::havok::HavokGame, world: &World, guids: &GuidMap) -> Result<usize, String> {
    use crate::subscriber_queue::{LINK_SEAT_PUMP, LINK_SUBSCRIBERS};
    let mut taken = 0;
    loop {
        let events = game.link_queue.pop(LINK_SEAT_PUMP, LINK_SUBSCRIBERS[LINK_SEAT_PUMP].per_pop)?;
        if events.is_empty() {
            return Ok(taken);
        }
        for e in &events {
            seat_link_event(world, guids, e);
        }
        taken += events.len();
    }
}

/// The seat pump's switch `0x53F110` on one link event (`eax` the event): on the kind (`+0x0C`), by the byte table
/// `0x53F288` and the jump table `0x53F270` (read from the bytes: kind 0 → `0x53F131`, 4 → `0x53F190`, 8 →
/// `0x53F1C0`, 0xC → `0x53F1D8`, 0x10 → `0x53F24C`; every other kind up to 0x10 → `0x53F26A`, above 0x10 the same by
/// `ja` at `0x53F11D`):
/// - kind 0 (the player's use of an entrance, `0x69D24D`): the object's (`+0x10`) RTHuman record (`0x5857E0` on
///   `0x17BF9C8`: the port's [`mercs2_core::RtHuman`] on the object's entity): none → nothing (`0x53F140`); `+0x3C` bit
///   `0x800` → `0x540690(object, +0x14)` (`0x53F159`); bit `0x1000` or bit `0x40` → nothing; else the entrance enter
///   `0x538FE0(object, +0x14)` (`0x53F182`);
/// - kind 4: `0x53A9F0(object, (i8) +0x21, &{+0x00, +0x04, +0x08})` (`0x53F1B2`);
/// - kind 8: `0x540990(object, +0x18, 0)` (`0x53F1CA`, the transfer to a seat);
/// - kind 0xC: `0x5358F0(+0x18)` with `eax` the object; when it answers false, a kind-0xD event {the position
///   `[0x11766F0..F8]`, the object, `+0x14`, 0, 0, bytes 0} through the poster `0x4239F0` (`0x53F1DF`–`0x53F241`);
/// - kind 0x10: the object's RiderLink record (`0x538E00` on `0xDF8408`): its `+4` 0xA becomes 0xF (`0x53F24C`–
///   `0x53F263`).
///
/// **LOG** (each callee unported, or a record the port does not hold): `0x540690` (unassigned), `0x538FE0` (this
/// stream's: the entrance enter, its animated route), `0x53A9F0`, `0x540990`, `0x5358F0`, and kind 0x10's RiderLink
/// record (the [`crate::havok::ScriptSeats`] stand-in holds no RiderLink records): one stderr line each, naming the
/// address, the stream and the event; nothing else follows.
pub fn seat_link_event(world: &World, guids: &GuidMap, e: &crate::subscriber_queue::LinkEvent) -> SeatArm {
    let log = |address: u32, what: &str, stream: &str| {
        eprintln!(
            "[link-queue] LOG: the seat pump 0x53F110 kind 0x{:X} reaches 0x{address:06X} ({what}, {stream} stream, not ported): object 0x{:08X} target 0x{:08X} seat 0x{:08X}",
            e.kind, e.object, e.target, e.seat
        );
        SeatArm::Logged(address)
    };
    match e.kind {
        0 => {
            let flags = guids.entity_of(e.object).and_then(|entity| world.get::<&mercs2_core::RtHuman>(entity).ok().map(|r| r.flags_3c));
            match flags {
                None => SeatArm::Nothing,
                Some(f) if f & 0x800 != 0 => log(0x54_0690, "the RTHuman +0x3C bit 0x800 arm", "unassigned"),
                Some(f) if f & 0x1000 != 0 || f & 0x40 != 0 => SeatArm::Nothing,
                Some(_) => log(0x53_8FE0, "the entrance enter", "vehicles"),
            }
        }
        4 => log(0x53_A9F0, "kind 4's callee", "unassigned"),
        8 => log(0x54_0990, "the transfer to a seat", "vehicles"),
        0xC => log(0x53_58F0, "kind 0xC's test and its kind-0xD post", "unassigned"),
        0x10 => log(0x53_8E00, "the RiderLink record's +4 0xA -> 0xF (no RiderLink records: the ScriptSeats stand-in)", "vehicles"),
        _ => SeatArm::Nothing,
    }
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

    /// The seat pump `0x532F80` over the link-event queue and its switch `0x53F110`: kind 0 by the object's RTHuman
    /// `+0x3C` (none → nothing; `0x800` → `0x540690`; `0x1000` / `0x40` → nothing; else the entrance enter
    /// `0x538FE0`); kinds 4 / 8 / 0xC / 0x10 to their callees; kinds 3 / 7 and 0x11 to nothing. The pump takes its
    /// own copy of each event, sixteen a pop, and leaves the others' copies.
    #[test]
    fn the_seat_pump_switches_on_the_events_kind() {
        use crate::subscriber_queue::{LinkEvent, LINK_PHYSICS_PUMP, LINK_SEAT_PUMP};
        const HERO: u32 = 0x4000_5398;
        let mut world = World::new();
        let mut guids = GuidMap::new();
        let hero = world.spawn((mercs2_core::RtHuman::at_creation(None, false),));
        guids.bind(HERO, hero);
        let use_of = |object: u32| LinkEvent { kind: 0, object, target: 0x4004_9FBE, ..LinkEvent::default() };
        let flags = |f: u16| {
            world.get::<&mut mercs2_core::RtHuman>(hero).unwrap().flags_3c = f;
            seat_link_event(&world, &guids, &use_of(HERO))
        };
        assert_eq!(flags(0), SeatArm::Logged(0x53_8FE0), "the entrance enter");
        assert_eq!(flags(0x80), SeatArm::Logged(0x53_8FE0), "the carried bit 7 is no test of the arm");
        assert_eq!(flags(0x800), SeatArm::Logged(0x54_0690));
        assert_eq!(flags(0x1000), SeatArm::Nothing);
        assert_eq!(flags(0x40), SeatArm::Nothing);
        assert_eq!(flags(0x840), SeatArm::Logged(0x54_0690), "0x800 is tested first");
        assert_eq!(seat_link_event(&world, &guids, &use_of(0x4000_0001)), SeatArm::Nothing, "no RTHuman record");
        let kind = |k: u32| seat_link_event(&world, &guids, &LinkEvent { kind: k, object: HERO, ..LinkEvent::default() });
        assert_eq!([4, 8, 0xC, 0x10].map(kind), [0x53_A9F0, 0x54_0990, 0x53_58F0, 0x53_8E00].map(SeatArm::Logged));
        assert_eq!([1, 2, 3, 5, 7, 0xB, 0xF, 0x11, 0xFFFF_FFFF].map(kind), [SeatArm::Nothing; 9]);
        let mut game = crate::havok::HavokGame::default();
        for k in 0..20 {
            assert!(game.post_link_event(&LinkEvent { kind: 3, object: k, ..LinkEvent::default() }));
        }
        assert_eq!(seat_pump(&mut game, &world, &guids).unwrap_or_else(|e| panic!("{e}")), 20);
        assert_eq!((game.link_queue.waiting(LINK_SEAT_PUMP), game.link_queue.waiting(LINK_PHYSICS_PUMP)), (0, 20));
        assert_eq!(seat_pump(&mut game, &world, &guids).unwrap_or_else(|e| panic!("{e}")), 0);
    }
}
