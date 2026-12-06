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
        instant_seat_message(c, &stream.borrow(), &world.borrow(), &guids.borrow(), game)?;
        game.post_seat_events(c)?;
    }
    let templates = stream.borrow();
    apply_seat_changes(&mut world.borrow_mut(), &guids.borrow(), templates.template_seats(), game, havok, &changes)?;
    Ok(changes.len())
}

/// `pandemic_hash_m2("EnterVehicleImmediate")`, the event the instant seat posts (`0x53A249`).
pub const EVENT_ENTER_VEHICLE_IMMEDIATE: u32 = 0xD7DF_D0BE;
/// `pandemic_hash_m2("MountLadderImmediate")`, its event for an entrance with `bLadder` (`0x53A242`).
pub const EVENT_MOUNT_LADDER_IMMEDIATE: u32 = 0x9E74_E20B;

/// The instant seat `0x539FF0`'s message to the rider's HumanStateMachine, after its seat change `0x534A50`
/// (`0x53A14D`): when the rider has one (`0x520EF0` on `0xDF9990` at `0x53A201`, row and object; here its
/// [`mercs2_core::HumanState`]), `{rider, event, 0}` posted to the AI message ring (`0x423D10` at `0x53A262`,
/// [`crate::havok::HavokGame::ai_ring`]), whose HumanStateMachine reader takes it after the seat pump
/// ([`crate::spawn::hsm_ring_reader`]). The event is [`EVENT_MOUNT_LADDER_IMMEDIATE`] when the entrance's
/// EntranceParameters record (`0x5857E0` on `0x17BD858`) has `+0x18` bit 2 (`bLadder`, `0x53A23E`), else
/// [`EVENT_ENTER_VEHICLE_IMMEDIATE`] (also for no record, `0x53A23C`). Only a change that takes a seat posts; the
/// hijack arm (`0x53A15A`, which returns before the message) is not a seat change the port makes.
///
/// The entrance: the record of the call's entrance argument (`[esp+0x1C]`, `0x53A063`), else that of the entrance
/// `0x535CC0(rider, seat, 0)` picks when the argument is 0 (`0x53A20F..0x53A235`). The port's seat path passes no
/// entrance (its seat link writes the entrance 0, `0x534A79`), and EntranceParameters holds no record of key 0, so the
/// entrance is `0x535CC0`'s. **STAND-IN** (inventory row 20): `0x535CC0` is not ported; the vehicle's entrances (its
/// RuntimeEntranceLink rows, [`crate::game_world::StreamingWorld::entrance_links`]) are read, and when they agree on
/// `bLadder` that is the answer whichever one it picks; a vehicle with none is taken as `0x535CC0` answering 0 (no
/// record: EnterVehicleImmediate; INFERRED). Entrances that disagree (57 shipped vehicle templates mix ladder and other
/// entrances: guntrucks, boats, destroyers) **LOG** one line naming `0x535CC0` (unported, stream vehicles) and post as
/// `0x535CC0` answering 0 would: EnterVehicleImmediate.
pub fn instant_seat_message(
    change: &crate::script_host::SeatChange,
    stream: &crate::game_world::StreamingWorld,
    world: &World,
    guids: &GuidMap,
    game: &mut crate::havok::HavokGame,
) -> Result<(), String> {
    let Some((vehicle, seat)) = &change.to else { return Ok(()) };
    let Ok(rider) = u32::try_from(change.rider) else { return Err(format!("the instant seat 0x539FF0: rider 0x{:X} is not an entity key", change.rider)) };
    let Ok(vehicle) = u32::try_from(*vehicle) else { return Err(format!("the instant seat 0x539FF0: vehicle 0x{vehicle:X} is not an entity key")) };
    let has_hsm = guids.entity_of(rider).is_some_and(|e| world.get::<&mercs2_core::HumanState>(e).is_ok());
    if !has_hsm {
        return Ok(());
    }
    let ladders: std::collections::BTreeSet<bool> =
        stream.entrance_links().attached_under(vehicle).into_iter().map(|k| stream.entrance_parameters(k).is_some_and(|p| p.flags & 4 != 0)).collect();
    let event = if ladders.len() > 1 {
        eprintln!(
            "[unported] 0x535CC0: rider 0x{rider:08X} into seat '{seat}' of 0x{vehicle:08X}, whose entrances differ in bLadder: the entrance pick (stream vehicles) is not ported; the instant seat goes on as with no entrance (EnterVehicleImmediate)"
        );
        EVENT_ENTER_VEHICLE_IMMEDIATE
    } else if ladders.contains(&true) {
        EVENT_MOUNT_LADDER_IMMEDIATE
    } else {
        EVENT_ENTER_VEHICLE_IMMEDIATE
    };
    game.ai_ring.post([rider, event, 0]);
    Ok(())
}

/// What the seat pump's switch `0x53F110` did with one link event ([`seat_link_event`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeatArm {
    /// A kind no arm takes (the table `0x53F288`'s index 5, or above 0x10: `0x53F26A`), or kind 0 with no RTHuman
    /// record for the object (`0x53F140`) or one whose `+0x3C` holds bit `0x1000` or `0x40` (`0x53F16C`, `0x53F174`).
    Nothing,
    /// An arm whose callee is not ported: it LOGGED one line and did nothing else. The callee's address and the
    /// arguments the switch passes it, in order (`0x53A9F0`'s third, a pointer to a copy of the event's `+0x00`..
    /// `+0x08`, as those three words).
    Logged(u32, Vec<u32>),
}

/// The seat pump `0x532F80`'s first loop (called from the master tick at `0x4C990C`): its link events from the
/// queue `0x11CA560`, sixteen a pop (`0x532F94`, handle `[0xD6CB70]`) until a pop answers 0 (`0x532FD7`), each to
/// the switch `0x53F110` ([`seat_link_event`]) in order. The pump's other loops (`0x4CEBA0` → `0x53F400`, `0x4B2230`
/// → `0x53F6A0`, the car / boat rings `0x40EA90` / `0x40EC20`, `0x406780` → `0x53F2A0`) are other queues: the rings'
/// are the port's [`crate::gameplay::GameplaySystems`] pump, the rest are not ported. `world` and `guids` answer the
/// RTHuman lookups. Answers the events it took.
///
/// The master tick runs it after the owner updates (`0x4C98AA`) and before the physics pump's second call
/// (`0x4C9C5B`); so does the port ([`crate::havok::step`]'s `seat_pump`, from [`crate::runtime::GameRuntime::tick`]).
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
/// address, the stream and the event; nothing else follows. For kind 0xC that is the arm as if `0x5358F0` answered
/// true (no kind-0xD post; **STAND-IN**: no port code posts kind 0xC).
///
/// Gated on the exe's bytes (test `the_seat_switch_is_the_exes`, `gate_data/seat_switch/rows_MM.tsv`; notes
/// `vehicle_bodies/gate/seat_switch.py` on the mid-mission capture).
pub fn seat_link_event(world: &World, guids: &GuidMap, e: &crate::subscriber_queue::LinkEvent) -> SeatArm {
    let log = |address: u32, args: Vec<u32>, what: &str, stream: &str| {
        eprintln!(
            "[link-queue] LOG: the seat pump 0x53F110 kind 0x{:X} reaches 0x{address:06X} ({what}, {stream} stream, not ported): object 0x{:08X} target 0x{:08X} seat 0x{:08X}",
            e.kind, e.object, e.target, e.seat
        );
        SeatArm::Logged(address, args)
    };
    match e.kind {
        0 => {
            let flags = guids.entity_of(e.object).and_then(|entity| world.get::<&mercs2_core::RtHuman>(entity).ok().map(|r| r.flags_3c));
            match flags {
                None => SeatArm::Nothing,
                Some(f) if f & 0x800 != 0 => log(0x54_0690, vec![e.object, e.target], "the RTHuman +0x3C bit 0x800 arm", "unassigned"),
                Some(f) if f & 0x1000 != 0 || f & 0x40 != 0 => SeatArm::Nothing,
                Some(_) => log(0x53_8FE0, vec![e.object, e.target], "the entrance enter", "vehicles"),
            }
        }
        4 => {
            let side = e.bytes_20[1] as i8 as i32 as u32;
            log(0x53_A9F0, vec![e.object, side, e.position[0], e.position[1], e.position[2]], "kind 4's callee", "unassigned")
        }
        8 => log(0x54_0990, vec![e.object, e.seat, 0], "the transfer to a seat", "vehicles"),
        0xC => log(0x53_58F0, vec![e.object, e.seat], "kind 0xC's test and its kind-0xD post", "unassigned"),
        0x10 => log(0x53_8E00, vec![e.object], "the RiderLink record's +4 0xA -> 0xF (no RiderLink records: the ScriptSeats stand-in)", "vehicles"),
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

    /// One row of the switch gate (`gate_data/seat_switch/rows_MM.tsv`, notes `vehicle_bodies/gate/seat_switch.py`).
    struct SwitchRow {
        case: String,
        kind: u32,
        b21: u8,
        rec: Option<u32>,
        /// The exe's calls, without the RTHuman lookup `0x5857E0` (the port's is the entity lookup).
        calls: Vec<String>,
    }

    fn switch_rows() -> Vec<SwitchRow> {
        let hex = |s: &str| u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"));
        include_str!("../gate_data/seat_switch/rows_MM.tsv")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.starts_with("case\t"))
            .map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                assert_eq!(c.len(), 7, "{l}");
                let calls = if c[5] == "-" { Vec::new() } else { c[5].split(';').filter(|s| !s.starts_with("5857E0(")).map(str::to_string).collect() };
                SwitchRow { case: c[0].to_string(), kind: hex(c[1]), b21: hex(c[2]) as u8, rec: (c[3] != "-").then(|| hex(c[3])), calls }
            })
            .collect()
    }

    /// The gate's event: the floats 1.5, -2.0, 1000.25, the object, target and seat, `+0x1C` 0x11111111, `+0x20`
    /// 0x5A and the row's `+0x21`.
    fn switch_event(r: &SwitchRow) -> crate::subscriber_queue::LinkEvent {
        crate::subscriber_queue::LinkEvent {
            position: [0x3FC0_0000, 0xC000_0000, 0x447A_1000],
            kind: r.kind,
            object: 0x4000_5398,
            target: 0x4004_9FBE,
            seat: 0x4000_52A4,
            word_1c: 0x1111_1111,
            bytes_20: [0x5A, r.b21, 0xEE, 0xEE],
            stand_in_seat: None,
        }
    }

    /// An arm as the gate writes the call: `<callee>(<args>)`, `0x53A9F0`'s copy in brackets.
    fn arm_text(arm: &SeatArm) -> Option<String> {
        match arm {
            SeatArm::Nothing => None,
            SeatArm::Logged(a, args) if *a == 0x53_A9F0 => Some(format!("53A9F0({:08X},{:08X},[{:08X},{:08X},{:08X}])", args[0], args[1], args[2], args[3], args[4])),
            SeatArm::Logged(a, args) => Some(format!("{a:06X}({})", args.iter().map(|w| format!("{w:08X}")).collect::<Vec<_>>().join(","))),
        }
    }

    /// The switch with one deliberate error each, to show the rows tell each apart from the exe's.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum SwitchControl {
        /// Bit 0x1000 tested before 0x800.
        ThousandFirst,
        /// `+0x3C` read as a byte.
        ByteFlags,
        /// `+0x21` zero-extended.
        UnsignedSide,
        /// The kind's low byte switched on.
        KindLowByte,
    }

    /// [`seat_link_event`]'s decision with `c`'s error, as the gate's call text.
    fn controlled(c: SwitchControl, r: &SwitchRow) -> Option<String> {
        let e = switch_event(r);
        let kind = if c == SwitchControl::KindLowByte { e.kind & 0xFF } else { e.kind };
        let call = |a: u32, args: &[u32]| arm_text(&SeatArm::Logged(a, args.to_vec()));
        match kind {
            0 => {
                let f = r.rec.map(|w| if c == SwitchControl::ByteFlags { w & 0xFF } else { w & 0xFFFF })?;
                let enter = call(0x53_8FE0, &[e.object, e.target]);
                let bit800 = call(0x54_0690, &[e.object, e.target]);
                if c == SwitchControl::ThousandFirst {
                    if f & 0x1000 != 0 {
                        return None;
                    }
                    if f & 0x800 != 0 {
                        return bit800;
                    }
                } else if f & 0x800 != 0 {
                    return bit800;
                }
                if f & 0x1000 != 0 || f & 0x40 != 0 {
                    return None;
                }
                enter
            }
            4 => {
                let side = if c == SwitchControl::UnsignedSide { u32::from(r.b21) } else { r.b21 as i8 as i32 as u32 };
                call(0x53_A9F0, &[e.object, side, e.position[0], e.position[1], e.position[2]])
            }
            8 => call(0x54_0990, &[e.object, e.seat, 0]),
            0xC => call(0x53_58F0, &[e.object, e.seat]),
            0x10 => call(0x53_8E00, &[e.object]),
            _ => None,
        }
    }

    /// The switch `0x53F110` against the exe's bytes (`gate_data/seat_switch/rows_MM.tsv`, sha256 420c8163…; notes
    /// `vehicle_bodies/gate/seat_switch.py` on the mid-mission capture, every callee hooked): for each of the 51
    /// events (kinds 0..0x11 and five above, kind 0's `+0x3C` dword over 15 values and no record, kind 0xC's answer,
    /// kind 0x10's RiderLink record, kind 4's `+0x21`), the port's arm is the exe's first call after the RTHuman
    /// lookup, with the same arguments, or none when the exe calls none. Beyond it the exe goes on only where the
    /// port LOGS the callee it stands for: kind 0xC's kind-0xD post when `0x5358F0`'s `al` is 0 (3 rows) and kind
    /// 0x10's write of the record's `+4`. Negative controls, each pinned to the first row it breaks: 0x1000 tested
    /// first `flags_1800`, `+0x3C` as a byte `flags_800`, `+0x21` zero-extended `b21_85`, the kind's low byte
    /// `kind_104`.
    #[test]
    fn the_seat_switch_is_the_exes() {
        let rows = switch_rows();
        assert_eq!(rows.len(), 51);
        const HERO: u32 = 0x4000_5398;
        for r in &rows {
            let mut world = World::new();
            let mut guids = GuidMap::new();
            if let Some(w) = r.rec {
                let mut h = mercs2_core::RtHuman::at_creation(None, false);
                h.flags_3c = w as u16;
                guids.bind(HERO, world.spawn((h,)));
            }
            let port = arm_text(&seat_link_event(&world, &guids, &switch_event(r)));
            assert_eq!(port, r.calls.first().cloned(), "{}", r.case);
            let beyond = r.calls.len().saturating_sub(1);
            assert!(beyond == 0 || (r.kind == 0xC && r.calls[1].starts_with("4239F0(")), "{}: the exe goes on past the port's arm", r.case);
        }
        assert_eq!(rows.iter().filter(|r| r.calls.len() > 1).count(), 3, "kind 0xC's posts: kind_C, test_100, test_80000000");
        for (c, first) in [
            (SwitchControl::ThousandFirst, "flags_1800"),
            (SwitchControl::ByteFlags, "flags_800"),
            (SwitchControl::UnsignedSide, "b21_85"),
            (SwitchControl::KindLowByte, "kind_104"),
        ] {
            let broken = rows.iter().find(|r| controlled(c, r) != r.calls.first().cloned()).map(|r| r.case.as_str());
            assert_eq!(broken, Some(first), "{c:?}");
        }
    }

    /// The seat pump `0x532F80` over the link-event queue: it takes its own copy of each event, sixteen a pop, and
    /// leaves the others' copies.
    #[test]
    fn the_seat_pump_takes_its_own_copies() {
        use crate::subscriber_queue::{LinkEvent, LINK_PHYSICS_PUMP, LINK_SEAT_PUMP};
        let world = World::new();
        let guids = GuidMap::new();
        let mut game = crate::havok::HavokGame::default();
        for k in 0..20 {
            assert!(game.post_link_event(&LinkEvent { kind: 3, object: k, ..LinkEvent::default() }));
        }
        assert_eq!(seat_pump(&mut game, &world, &guids).unwrap_or_else(|e| panic!("{e}")), 20);
        assert_eq!((game.link_queue.waiting(LINK_SEAT_PUMP), game.link_queue.waiting(LINK_PHYSICS_PUMP)), (0, 20));
        assert_eq!(seat_pump(&mut game, &world, &guids).unwrap_or_else(|e| panic!("{e}")), 0);
    }
}
