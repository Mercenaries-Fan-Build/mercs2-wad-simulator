//! Riders in their seats, and vehicles in the scene.
//!
//! The streaming world's RiderLink and SeatLink relations say who sits in which seat of what
//! ([`StreamingWorld::seat_of_rider`](crate::game_world::StreamingWorld::seat_of_rider)). Each fixed step
//! [`scene_follows_vehicles`] writes each moved vehicle's transform to its SceneObject row, which
//! re-cells it in the hibernation grid.
//!
//! A seated rider is a `RuntimePhysicalLink` child of its vehicle, hung at its seat's hardpoint
//! ([`StreamingWorld::immediate_seat`](crate::game_world::StreamingWorld::immediate_seat)), and the link solve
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

/// What the agent constructor's `FUN_822BB608` reads of a rider's seat: the vehicle (`inner + 0x39C`) and the
/// controller its seat carries, tested in the exe's order `ControllerCar`, `ControllerTank`,
/// `ControllerHelicopter`, `ControllerBoat` on the seat object (its template's
/// [`mercs2_formats::seat_link::Seat::controller`]). The seat is the rider's RiderLink owner, the vehicle the seat's
/// SeatLink owner ([`StreamingWorld::seat_of_rider`](crate::game_world::StreamingWorld::seat_of_rider)). `None` on
/// foot; a seat whose template the port does not hold is an error.
///
/// INFERRED: a seat with none of the four is kind 7 in the exe when a `ControllerWeapon` record of the seat
/// has word 1 equal to word 0 of a `Turret` record of the vehicle, else kind 6; the port holds neither
/// record, and takes a seat whose `SeatParameters` word says gunner (bit 1) for the first.
pub fn seat_controller(stream: &crate::game_world::StreamingWorld, rider: u32) -> Result<Option<(u32, crate::ai::SeatController)>, String> {
    use crate::ai::SeatController;
    let Some(seat_key) = stream.seat_of_rider(rider) else { return Ok(None) };
    let key = stream.seat_vehicle(seat_key);
    let seat = stream.seat_template(seat_key).ok_or_else(|| format!("0x{rider:08X} sits in seat 0x{seat_key:08X}, whose template no vehicle template's SeatLink names"))?;
    let controller = match seat.controller {
        Some("ControllerCar") => SeatController::Car,
        Some("ControllerTank") => SeatController::Tank,
        Some("ControllerHelicopter") => SeatController::Helicopter,
        Some("ControllerBoat") => SeatController::Boat,
        _ if stream.seat_flags(seat_key).is_some_and(|f| f.word & 2 != 0) => SeatController::Weapon,
        _ => SeatController::Other,
    };
    Ok(Some((key, controller)))
}

/// What the readiness check `FUN_822FACE8` reads of `rider`'s seat
/// ([`crate::locomotion::ai_agent_readiness`]): `None` on foot, else the vehicle its seat is in (the seat
/// relations' answer, [`crate::script_host::GameScriptHost::seat_of`]) and whether the rider carries the label
/// [`crate::locomotion::VEHICLE_LABEL`]. A seat in an object that is not an entity key is an error.
pub fn seated_in(host: &crate::script_host::GameScriptHost, rider: u32) -> Result<Option<crate::locomotion::SeatedIn>, String> {
    let Some((vehicle, _)) = host.seat_of(u64::from(rider)) else { return Ok(None) };
    let vehicle = u32::try_from(vehicle).map_err(|_| format!("0x{rider:08X} is seated in 0x{vehicle:X}, which is not an entity key"))?;
    Ok(Some(crate::locomotion::SeatedIn { vehicle, vehicle_label: host.has_label_hash(u64::from(rider), crate::locomotion::VEHICLE_LABEL) }))
}

/// The seat changes the immediate seat and exit made ([`StreamingWorld::take_seat_changes`](crate::game_world::StreamingWorld::take_seat_changes)),
/// applied in their order to the riders' physics actors ([`crate::locomotion::change_seat`]): the seat left, then the
/// seat taken, each read as its `SeatParameters` record ([`StreamingWorld::seat_flags`](crate::game_world::StreamingWorld::seat_flags)).
/// A rider without a physics actor is left as the exe leaves it (each seat path finds no PhysicsActor of kind 1).
pub fn apply_seat_changes(
    world: &mut World,
    guids: &GuidMap,
    stream: &crate::game_world::StreamingWorld,
    game: &mut crate::havok::HavokGame,
    havok: &mut mercs2_physics::hkp::HavokWorld,
    changes: &[crate::game_world::SeatChange],
) -> Result<(), String> {
    use crate::locomotion::Riding;
    for c in changes {
        let Some(e) = guids.entity_of(c.rider) else { continue };
        if world.get::<&mercs2_physics::hkp::character::HumanPhysicsActor>(e).is_err() {
            continue;
        }
        let side = |s: Option<u32>| s.map_or(Riding::OnFoot, |seat| Riding::Seated(stream.seat_flags(seat)));
        crate::locomotion::change_seat(world, game, havok, e, side(c.from), side(c.to))?;
    }
    Ok(())
}

/// One drain of the seat changes made since the last drain ([`apply_seat_changes`]'s), in their order: each change's
/// link events through the poster `0x4239F0` ([`crate::havok::HavokGame::post_link_event`]), then the riders' physics
/// actors. The relations were written when the change was made (the immediate seat's seat link and seat complete, the
/// unlink). Answers how many changes it applied; a host with no streaming world attached has none.
pub fn drain_seat_changes(
    host: &std::cell::RefCell<crate::script_host::GameScriptHost>,
    world: &std::cell::RefCell<World>,
    guids: &std::cell::RefCell<GuidMap>,
    game: &mut crate::havok::HavokGame,
    havok: &mut mercs2_physics::hkp::HavokWorld,
) -> Result<usize, String> {
    let Some(stream) = host.borrow().stream() else { return Ok(0) };
    let changes = stream.borrow_mut().take_seat_changes();
    if changes.is_empty() {
        return Ok(0);
    }
    for c in &changes {
        for m in &c.ring {
            game.ai_ring.post(*m);
        }
        for e in &c.posts {
            game.post_link_event(e);
        }
    }
    apply_seat_changes(&mut world.borrow_mut(), &guids.borrow(), &stream.borrow(), game, havok, &changes)?;
    let spots = stream.borrow_mut().take_exit_spots();
    for (rider, vehicle) in spots {
        exit_spot_test(game, havok, &guids.borrow(), rider, vehicle);
    }
    Ok(changes.len())
}

/// `0x53C2C0`'s spot test after `ExitVehicleComplete` (`0x53C4D9`..`0x53C509`): `0x665AF0` (the rider's SceneObject row), the
/// ignored vehicle `0x53C1F0`, and `0x533EC0(0, position, [0xD1BDD8], rider, ignored, 0)` ([`crate::exit_spot::spot`]). A
/// spot that is not free runs `0x53AEA0` in the exe: a SecuROM VM stub (`0x24BA180`) whose body is not read, so it is LOGGED
/// once and the rider stays where he is. A query the port cannot answer is LOGGED once and moves nothing either.
fn exit_spot_test(game: &crate::havok::HavokGame, havok: &mut mercs2_physics::hkp::HavokWorld, guids: &GuidMap, rider: u32, vehicle: u32) {
    use crate::exit_spot::{ignored_vehicle, spot, Spot, SpotQuery, STANDING_HEIGHT};
    static ANNOUNCED: [std::sync::atomic::AtomicBool; 2] = [std::sync::atomic::AtomicBool::new(false), std::sync::atomic::AtomicBool::new(false)];
    let announce = |k: usize, line: String| {
        if !ANNOUNCED[k].swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!("{line}");
        }
    };
    let Some(row) = guids.scene(rider) else { return };
    let q = SpotQuery { position: row.pos, height: STANDING_HEIGHT, mask: 0, rider, ignored: ignored_vehicle(game, guids, vehicle), probe: false };
    match spot(game, havok, &q) {
        Ok(Spot::Free) => println!("[exit] 0x{rider:08X} left 0x{vehicle:08X}: the spot {:.3?} is free (0x533EC0)", q.position),
        Ok(not_free) => {
            println!("[exit] 0x{rider:08X} left 0x{vehicle:08X}: the spot {:.3?} is not free ({not_free:?}, 0x533EC0)", q.position);
            announce(0, "[unported] 0x0053AEA0 the placement of a rider whose exit spot is not free is a SecuROM VM stub (0x24BA180), not read; the rider stays where he is".to_string());
        }
        Err(e) => announce(1, format!("[unported] 0x00533EC0 for rider 0x{rider:08X}: {e}; the rider stays where he is")),
    }
}

/// `pandemic_hash_m2("EnterVehicleImmediate")`, the event the instant seat posts (`0x53A249`).
pub const EVENT_ENTER_VEHICLE_IMMEDIATE: u32 = 0xD7DF_D0BE;
/// `pandemic_hash_m2("ExitVehicleComplete")`, the event the leave `0x53C2C0` posts for the rider (`0x53C4B7`).
pub const EVENT_EXIT_VEHICLE_COMPLETE: u32 = 0xF683_4DA2;
/// `pandemic_hash_m2("Complete")`, a clip's end event: the seat pump's ring loop `0x53F400` (`0x53F40B`).
pub const EVENT_COMPLETE: u32 = 0xB674_1F78;
/// `pandemic_hash_m2("Abort")`, the event `0x53F400` hands to `0x5354A0` (`0x53F414`; posted at `0x6682D9`).
pub const EVENT_ABORT: u32 = 0xD6F0_4A29;
/// `pandemic_hash_m2("EnterVehicleOpenDoor")` (`0x539197`, `0x539317`).
pub const EVENT_ENTER_VEHICLE_OPEN_DOOR: u32 = 0x32F4_4843;
/// `pandemic_hash_m2("EnterVehicle")` (`0x539335`, `0x53A390`'s state-1 post).
pub const EVENT_ENTER_VEHICLE: u32 = 0xFDB5_0EC7;
/// `pandemic_hash_m2("EnterVehicleCloseDoor")` (`0x53A542`).
pub const EVENT_ENTER_VEHICLE_CLOSE_DOOR: u32 = 0xEE0B_2021;
/// `pandemic_hash_m2("ExitVehicle")` (`0x53BDF4`, `0x53C0F0`).
pub const EVENT_EXIT_VEHICLE: u32 = 0x57B2_5A1F;
/// `pandemic_hash_m2("ExitVehicleOpenDoor")` (`0x53BDCD`).
pub const EVENT_EXIT_VEHICLE_OPEN_DOOR: u32 = 0x253F_F6BB;
/// `pandemic_hash_m2("ExitVehicleCloseDoor")` (`0x53C170`).
pub const EVENT_EXIT_VEHICLE_CLOSE_DOOR: u32 = 0xA80F_4BC9;
/// `pandemic_hash_m2("ExitVehicleDitch")` (`0x53B7CA`, flag 0).
pub const EVENT_EXIT_VEHICLE_DITCH: u32 = 0x361E_8497;
/// `pandemic_hash_m2("ExitVehicleRagdoll")` (`tools/pandemic_hash.py --m2`): the HumanStateMachine's `InVehicle` transition to
/// `Upright.Knockdown` (`ws-hurt1/humanstate.txt`).
pub const EVENT_EXIT_VEHICLE_RAGDOLL: u32 = 0xBFFC_EEA0;
/// `pandemic_hash_m2("MountLadderImmediate")`, its event for an entrance with `bLadder` (`0x53A242`).
pub const EVENT_MOUNT_LADDER_IMMEDIATE: u32 = 0x9E74_E20B;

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
    /// Kind 0 with an RTHuman record that holds neither `0x800`, `0x1000` nor `0x40`: the entrance enter
    /// `0x538FE0(rider, entrance)` (`0x53F182`), which needs the streaming world and is run after the step.
    EntranceEnter { rider: u32, entrance: u32 },
    /// Kind 4: the exit `0x53A9F0(rider, side, &position)` (`0x53F1B2`), run after the step as well. The port's exit takes
    /// the rider alone: its one poster, the AI's `0x56B390`, gives side 0 and the zero position.
    Exit { rider: u32, side: u32, position: [u32; 3] },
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
            match seat_link_event(world, guids, e) {
                SeatArm::EntranceEnter { rider, entrance } => game.entrance_enters.push((rider, entrance)),
                SeatArm::Exit { rider, .. } => game.seat_exits.push(rider),
                SeatArm::Nothing | SeatArm::Logged(..) => {}
            }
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
/// stream's: the entrance enter, its animated route), `0x540990`, `0x5358F0`, and kind 0x10's RiderLink
/// record write (the RiderLink relation is the streaming world's, which the seat pump inside the Havok step does not
/// reach; no port code posts kind 0x10 or writes a record's `+4` 0xA): one stderr line each, naming the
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
                Some(_) => SeatArm::EntranceEnter { rider: e.object, entrance: e.target },
            }
        }
        4 => SeatArm::Exit { rider: e.object, side: e.bytes_20[1] as i8 as i32 as u32, position: e.position },
        8 => log(0x54_0990, vec![e.object, e.seat, 0], "the transfer to a seat", "vehicles"),
        0xC => log(0x53_58F0, vec![e.object, e.seat], "kind 0xC's test and its kind-0xD post", "unassigned"),
        0x10 => log(0x53_8E00, vec![e.object], "the RiderLink record's +4 0xA -> 0xF (the RiderLink relation is the streaming world's, not reached from the seat pump)", "vehicles"),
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

/// The composite action `E22B6FE7`'s gunner tree handles, in the order `FUN_00741950` adds the clip nodes (root
/// `+0x2C`, `+0x30`, `+0x34`, `+0x38`, `+0x3C`, `+0x44`, `+0x48`, listing `0x7419EA`..`0x741B69`); `0x32426824` is
/// `gunner_idle_fb`. `HANDOVER_GUNNER_6B` §1a.
pub const GUNNER_TREE_HANDLES: [u32; 7] = [0x299D_C9C3, 0xDC2A_4F61, 0x77B6_E2B1, 0x3242_6824, 0x3242_6824, 0xDB74_BCBC, 0xDB74_BCBC];

/// The index in [`GUNNER_TREE_HANDLES`] of `gunner_idle_fb` (`0x32426824`).
pub const GUNNER_IDLE_NODE: usize = 3;

/// `[0x17CFA68]`, 35 degrees: the gun pitch at which the barrel clips reach full weight (`0x7423D0`: `s = P.+0x10 / 0.6108652`).
pub const GUNNER_PITCH_SCALE: f32 = 0.610_865_2;

/// What the gunner tree's root update (`0x7423D0`, `0x742A33..0x742BFC`) takes from the gun's aim record `P`: the weights of the
/// three barrel clips (root `+0x2C`, `+0x30`, `+0x34`: [`GUNNER_TREE_HANDLES`] 0, 1, 2) and the one point `t` of their length
/// each is held at (`time = duration * t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GunnerAimRule {
    pub weights: [f32; 3],
    pub t: f32,
}

/// The rule of `0x7423D0`: `s = pitch / 35 degrees`; weights `clamp(s, 0, 1)`, `1 - clamp(|s|, 0, 1)`, `clamp(-s, 0, 1)`;
/// `d = wrap(Aturn - yaw)` with the smoothed turn angle `Aturn` 0 (the live tree's value; the turn clips are not run);
/// `t = clamp((pi/4 + d) / (pi/2), 0, 1)`. `pitch` and `yaw` are `P.+0x10` and `P.+0xC`, INFERRED to be the turret's
/// angles: the yaw the gun's bone has, the pitch above 0 with the barrel UP, the other way round than the bone's. With the
/// barrel up the grips go down and the original's gunner ducks (scene `vehicles/gunner_aim_mix`).
pub fn gunner_aim_rule(pitch: f32, yaw: f32) -> GunnerAimRule {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};
    let s = pitch / GUNNER_PITCH_SCALE;
    let d = (-yaw + PI).rem_euclid(TAU) - PI;
    GunnerAimRule { weights: [s.clamp(0.0, 1.0), 1.0 - s.abs().clamp(0.0, 1.0), (-s).clamp(0.0, 1.0)], t: ((FRAC_PI_4 + d) / FRAC_PI_2).clamp(0.0, 1.0) }
}

/// The seated gunner's tree state on the hero: the four clips the pose is built from (barrel clips A, B, C and `gunner_idle_fb`),
/// the gun's bone angles and the idle clip's own time. The pose step ([`gunner_palette`]) builds the skin from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GunnerAim {
    pub clips: [u32; 4],
    pub yaw: f32,
    pub pitch: f32,
    pub idle_time: f32,
}

/// One clip's pose in the rig's bone order: the bones the clip's tracks do not reach keep their bind local.
fn gunner_clip_pose(ma: &crate::scene::ModelAnim, clip: u32, time: f32) -> Result<std::rc::Rc<Vec<mercs2_anim::graph::BonePose>>, String> {
    use mercs2_anim::graph::BonePose;
    let ca = ma.clips.get(&clip).ok_or_else(|| format!("gunner clip 0x{clip:08X} is not loaded on the hero's model"))?;
    let sample = ca.clip.sample_local(time);
    let mut bones: Vec<BonePose> = crate::pose::bind_qs(&ma.rig).iter().map(crate::spawn::bone_pose_of_qs).collect();
    for (track, bone) in ca.track_to_hier.iter().enumerate() {
        if track >= ca.num_transform_tracks {
            break;
        }
        if let (Some(&b), Some(qs)) = (bone.as_ref(), sample.get(track)) {
            if let Some(slot) = bones.get_mut(b) {
                let mut p = crate::spawn::bone_pose_of_qs(qs);
                let n = p.rotation.iter().map(|c| c * c).sum::<f32>().sqrt();
                if n > 1e-6 {
                    p.rotation.iter_mut().for_each(|c| *c /= n);
                }
                *slot = p;
            }
        }
    }
    Ok(std::rc::Rc::new(bones))
}

/// The pose of the gunner tree (`FUN_00741950`'s graph), built from the exe's own nodes: the 3-track mixer `+0x58` over the barrel
/// clips (weights and scrub times from [`gunner_aim_rule`]); the 8-track mixer `+0x68` over it twice (`+0x6C` plain, `+0x70`
/// masked to the 48 upper bones `0xD09478`) and over blend A `+0x40`, the Subtract node (`0x7459F0`) of `gunner_idle_fb` playing
/// and `gunner_idle_fb` at its constructor time, as an additive track (mode 1). Blend B `+0x4C` (`DB74BCBC` against itself, both
/// at time 0, as `0x7423D0` leaves them unless the seat record's flag `+0x26 & 0x10` is set) is the identity delta and is not
/// evaluated: STAND-IN for that flag's case. Returns the skin palette.
pub fn gunner_palette(ma: &crate::scene::ModelAnim, mix: &GunnerAim) -> Result<Vec<[[f32; 4]; 4]>, String> {
    use mercs2_anim::graph::{Blend, BoneTable, Subtract};
    let rule = gunner_aim_rule(mix.pitch, mix.yaw);
    let dur = |clip: u32| ma.clips.get(&clip).map(|c| c.clip.duration.max(1e-3)).ok_or_else(|| format!("gunner clip 0x{clip:08X} is not loaded on the hero's model"));
    let reference: Vec<_> = crate::pose::bind_qs(&ma.rig).iter().map(crate::spawn::bone_pose_of_qs).collect();
    let mut barrel = Vec::new();
    for i in 0..3 {
        barrel.push(gunner_clip_pose(ma, mix.clips[i], dur(mix.clips[i])? * rule.t)?);
    }
    let mut aim = Blend::new(3, 0);
    for (i, w) in rule.weights.iter().enumerate() {
        let slot = aim.add_track(*w)?;
        aim.slots_mut()[slot].source = Some(i as u32);
    }
    let aim_pose = aim.evaluate(&reference, |s| barrel.get(s as usize).cloned().ok_or_else(|| format!("gunner mixer source {s}")))?;
    let idle = mix.clips[3];
    let idle_dur = dur(idle)?;
    let delta = Subtract.evaluate(&gunner_clip_pose(ma, idle, mix.idle_time % idle_dur)?, &gunner_clip_pose(ma, idle, 0.0)?)?;
    let hashes: Vec<u32> = ma.rig.iter().map(|b| b.name_hash).collect();
    let bones = BoneTable::of_skeleton(&hashes)?;
    let mut top = Blend::new(8, 0);
    for (source, masked, additive) in [(10u32, false, false), (10, true, false), (11, false, true)] {
        let slot = top.add_track(1.0)?;
        let t = &mut top.slots_mut()[slot];
        t.source = Some(source);
        if masked {
            t.set_bone_mask(hashes.len(), &mercs2_anim::action_masks::MASK_D09478, &bones)?;
        }
        if additive {
            t.flags |= 1;
        }
    }
    let pose = top.evaluate(&reference, |s| match s {
        10 => Ok(aim_pose.clone()),
        11 => Ok(delta.clone()),
        _ => Err(format!("gunner top mixer source {s}")),
    })?;
    let layer = crate::pose::PoseLayer { priority: crate::pose::CLIP_PRIORITY, locals: pose.iter().enumerate().map(|(b, p)| (b, crate::spawn::qs_of_bone(p))).collect() };
    Ok(crate::pose::compose(&ma.rig, &crate::pose::layered_locals(&ma.rig, &[layer])).palette)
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
/// transform, which queues the grid re-cell (`0x518140`). It is the vehicle's own physics actor that writes it, the
/// slot `0x432CD0` every PhysicsActor vtable (`0xBA8EA0`..`0xBAA2E8`) shares, so the physics listener skips it (`0x434EAF`)
/// and the link tree's hears it ([`GuidMap::commit_actor_transform`]). Pushed back into the body it would put a car that
/// stands still where the row's 16-bit rotation says, each frame anew.
pub fn scene_follows_vehicles(world: &World, guids: &mut GuidMap) {
    for (e, _, t) in world.query::<(mercs2_core::Entity, &Vehicle, &Transform)>().iter() {
        let Some(key) = guids.key_of(e) else { continue };
        let (pos, quat) = (t.translation.to_array(), t.rotation.to_array());
        if guids.scene(key).is_some_and(|row| row.pos != pos || row.quat != quat) {
            guids.commit_actor_transform(key, pos, quat);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_core::glam::Vec3;
    use mercs2_core::SceneRow;

    /// The mid dump's live root (`0x1E931500`, aim 0/0): weights 0/1/0 and the scrub at half the length (`HANDOVER_GUNREAD_2B`).
    #[test]
    fn the_gunner_rule_at_rest_is_the_live_roots() {
        let r = gunner_aim_rule(0.0, 0.0);
        assert_eq!(r.weights, [0.0, 1.0, 0.0]);
        assert!((r.t - 0.5).abs() < 1e-6);
    }

    /// 45 degrees to one side = start, the other = end; the pitch clips take over past 35 degrees.
    #[test]
    fn the_gunner_rule_scrubs_by_yaw_and_weighs_by_pitch() {
        assert!(gunner_aim_rule(0.0, std::f32::consts::FRAC_PI_4).t < 1e-6);
        assert!((gunner_aim_rule(0.0, -std::f32::consts::FRAC_PI_4).t - 1.0).abs() < 1e-6);
        let up = gunner_aim_rule(GUNNER_PITCH_SCALE, 0.0);
        assert_eq!(up.weights, [1.0, 0.0, 0.0]);
        let down = gunner_aim_rule(-0.5 * GUNNER_PITCH_SCALE, 0.0);
        assert_eq!(down.weights, [0.0, 0.5, 0.5]);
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
        assert!(guids.take_transform_writes().is_empty(), "its own body does not hear it");
        assert_eq!(guids.take_actor_commits().len(), 1, "the link tree does");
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
        }
    }

    /// An arm as the gate writes the call: `<callee>(<args>)`, `0x53A9F0`'s copy in brackets.
    fn arm_text(arm: &SeatArm) -> Option<String> {
        match arm {
            SeatArm::Nothing => None,
            SeatArm::Logged(a, args) if *a == 0x53_A9F0 => Some(format!("53A9F0({:08X},{:08X},[{:08X},{:08X},{:08X}])", args[0], args[1], args[2], args[3], args[4])),
            SeatArm::Exit { rider, side, position: [x, y, z] } => Some(format!("53A9F0({rider:08X},{side:08X},[{x:08X},{y:08X},{z:08X}])")),
            SeatArm::Logged(a, args) => Some(format!("{a:06X}({})", args.iter().map(|w| format!("{w:08X}")).collect::<Vec<_>>().join(","))),
            SeatArm::EntranceEnter { rider, entrance } => Some(format!("538FE0({rider:08X},{entrance:08X})")),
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
