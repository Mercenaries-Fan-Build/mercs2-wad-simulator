//! New file (one reason): the ambient population's frame inside the population tick `FUN_00502510` — the driver
//! `0x503020`, `0x502280`, the density `0x5051A0` with its placer and spawn, the creator `0x50AC70`, `0x50AC20` — wired
//! over the engine's seams, too large for the fixed step in `world.rs`.
//!
//! The population crate holds the ported functions; this holds their state across frames and answers their seams from
//! the game. Systems nobody has ported yet are reported once each (`[unported] 0x…`: the address, the system, its owning
//! stream, the inputs) and the caller goes on as if that system did nothing (BRIEF, user 2026-12-05).

use std::cell::RefCell;
use std::collections::BTreeSet;

use mercs2_core::random::Lcg;
use mercs2_engine::ai::behaviours::{self, Bystander};
use mercs2_engine::ai::mind::Command;
use mercs2_engine::ai::post::Message;
use mercs2_engine::ai::reactor::{CrowdEvent, Post, Reactor, ReactorQueues, ReactorWorld, Records};
use mercs2_engine::game_world::{AmbientRoads, StreamRoads, StreamingWorld};
use mercs2_engine::link_tree::LinkFrame;
use mercs2_engine::population::density::{LIST_SLOTS, MAX_PLAYERS};
use mercs2_engine::population::{
    ambient_driver, density_update, despawn_tick, fill_route, sparse_flag, spawn, AheadQuery, AmbientSpawn, AmbientSpawner, Anchors, CellGrid, ComponentMap, GridTunables, TenHz,
    DensityInputs, DensityState, DespawnInputs, DespawnSource, DriverEvent, DriverInputs, DriverSource, DriverState, DriverWorld, IntersectionLinks, JunctionRows, MemberAt,
    MembershipEnv, MembershipEvent, PopMembership, RoadIntersections, RoadLookup, RoadSource, RoadTable, RoadView, RouteList, RoutePlacer, SpawnArgs,
    SpawnInputs, SpawnSource, SpawnState, SpawnedUnits, TableLookup, UnitCatalog, LABEL_KEEP, PEOPLE_KIND, VEHICLE_KIND,
};
use mercs2_engine::physics::hkp::ground::GroundAnswer;

/// `[0x17BFA6C]`: the `RtPopMembership` container's type word, the ECS notifies' argument (0xF0 in both captures; the
/// type registration that assigns it is not read).
const MEMBERSHIP_TYPE: i16 = 0xF0;
/// `[0x17BFA70]` and the map's rows per page and first grow, as the mid-mission capture's `RtPopMembership` map holds
/// them (flags 0x28, pages of 0x20); the container's constructor is not read (INFERRED).
const MEMBERSHIP_FLAGS: u32 = 0x28;
const MEMBERSHIP_PAGE: usize = 0x20;
/// The creator's flags to the spawn worker (`0x50AC9F`: `push 5`).
const CREATE_FLAGS: u32 = 5;
/// `[0xCFB58A]`: the ECS notifies run (1 in the image and both captures; only `0x674761` clears it, around a call).
const NOTIFY: bool = true;
/// `[0xDFDDC8]`: the grid start's offset factor (1000.0 in the image and every capture).
const GRID_THOUSAND: f32 = 1000.0;
/// `[0xDFDDCC]`: the 10 Hz counter's lag word (−10.0 in the image and the mid-mission capture).
const TEN_HZ_LAG: f32 = -10.0;
/// The on-foot hero's `PhysicsActor` kind: its vtable `0xBA8D90` (both captures' humans) `+0xE0` = `0x63EF20`, `mov
/// eax, 1; ret`.
const HUMAN_ACTOR_KIND: u32 = 1;
/// STAND-IN: the kind a vehicle's actor answers ([`GameDriver::physics_actor`]): the captures' vehicle actors answer 0xA
/// (vtable `0xBA9200`, `+0xE0` = `0x68EAE0`, `mov eax, 0xA`) and 2 (vtable `0xBA94A0`, `+0xE0` = `0x646200`, `mov eax,
/// 2`); the port does not know a vehicle's actor class. The head tests the kind only against 1 (`0x50358B`), which
/// neither is.
const VEHICLE_ACTOR_KIND: u32 = 0;

/// The unported systems reported so far, by address.
#[derive(Default)]
pub struct Reports(RefCell<BTreeSet<u32>>);

impl Reports {
    /// One line the first time `addr` is reached.
    pub fn once(&self, addr: u32, line: impl FnOnce() -> String) {
        if self.0.borrow_mut().insert(addr) {
            println!("[unported] 0x{addr:08X} {}", line());
        }
    }
}

/// The ambient population's words across frames.
pub struct Ambient {
    /// `FUN_00503020`'s words (`0x198D8EC`, `0xED558C`.., the heights, the ring and turn angles).
    pub driver: DriverState,
    /// The `RtPopMembership` container `0x17BFA68` with its kind lists and `RtPathMember` rows.
    pub members: PopMembership,
    /// The route lists `0x17965B8 + 0x1218 L`.
    pub routes: [RouteList; LIST_SLOTS],
    /// `[0x198D90C]`: the placer's group cursor.
    pub cursor: i32,
    /// `[0x1175D70]` and `0x198D910..0x198D9C3`.
    pub density: DensityState,
    /// `[0x198D9C4]`.
    pub spawn: SpawnState,
    /// `[0x1175D7C]` = `0x14B7EA0`: the spawned keys `0x4E8EB0` keeps (list B) with list A, the key set and the
    /// despawn walk's cursor `[0x198D8E8]`.
    pub spawned: SpawnedUnits,
    /// `0xED55B0` / `0xED55C8`: the desired people / vehicles per player the region select `0x4D60E0` writes.
    pub desired_people: [i32; MAX_PLAYERS],
    pub desired_vehicles: [i32; MAX_PLAYERS],
    /// The cell grid `[0xDCEC30]` the spawn tests (`0x50B021`) and the tick decays (`0x502547`).
    pub grid: CellGrid,
    /// The 10 Hz counter `0x4DF000` (`[0x11766E4]`..).
    pub clock: TenHz,
    /// The AI stimulus reactor, whose frame `0x59AE40` moves the bystanders ([`Ambient::react`]).
    pub reactor: Reactor,
    /// The people the creator made whom the AI manager takes into the reactor (`0x59AC20`) before its next frame: the
    /// creator only asks for their kind (`0x58F200`, a queued change).
    pub arrivals: Vec<u32>,
}

impl Ambient {
    /// The load image's state: every word zero (past `.data`'s raw size), the membership container empty; then the
    /// level start's grid step `0x5013CF..0x501445` with the image's tunables ([`GridTunables::IMAGE`], the values all
    /// five captures hold; their loader `0x4C3EC9`'s source is not read). The level start `FUN_00501280` has no direct
    /// caller in the image (INFERRED a slot call): the port runs it as the world is built.
    pub fn new() -> Ambient {
        let mut grid = CellGrid::default();
        grid.start(&GridTunables::IMAGE, GRID_THOUSAND);
        let mut map = ComponentMap::new();
        map.flags = MEMBERSHIP_FLAGS;
        map.page = MEMBERSHIP_PAGE;
        map.initial = MEMBERSHIP_PAGE;
        Ambient {
            driver: DriverState::default(),
            members: PopMembership::new(map, MEMBERSHIP_TYPE),
            routes: std::array::from_fn(|_| RouteList::default()),
            cursor: 0,
            density: DensityState::default(),
            spawn: SpawnState::default(),
            spawned: SpawnedUnits::default(),
            desired_people: [0; MAX_PLAYERS],
            desired_vehicles: [0; MAX_PLAYERS],
            grid,
            clock: TenHz::default(),
            reactor: Reactor::default(),
            arrivals: Vec::new(),
        }
    }

    /// The reactor's frame (`0x502591` → `0x59AE40(dt)`): first the people waiting to be taken in, each run once
    /// (`0x59AC20`), then [`Reactor::frame`]. INFERRED: the exe applies the creator's queued change of kind before this
    /// frame's place. The orders it gives are left in `street`.
    pub fn react(&mut self, dt: f32, rng: &mut Lcg, street: &mut Street) {
        for key in std::mem::take(&mut self.arrivals) {
            self.reactor.enter(key, rng, |reactor, who, rng| behaviours::run(reactor, who, 0.0, rng, street));
        }
        self.reactor.frame(dt, rng, street);
    }

    /// The delete listener `FUN_00501ED0` (the table `0x00DCEB80`'s fourth entry, which the delete queue's consumer
    /// `0x4F2A90` calls with each record's key before the deactivation, `0x004F2B44`): the key leaves the despawn set,
    /// its `RtPopMembership` row and lists B / A ([`mercs2_engine::population::unit_deleted`], the membership's
    /// notifies handed on as the tick's are). Its two calls outside the population are reported once each and do
    /// nothing: the disposer's `0x4E5630` (`[0x245F948]` = `0x6BC3F0`, the table `0x16D686C`; the disposer
    /// `0x4E6110` / `0x4E6270` is not ported) and the AI's `0x58F0F0([0x1175E54], key)` (`[0x245F7D4]`, AI stream).
    pub fn unit_deleted(&mut self, key: u32, sw: &mut StreamingWorld, is_client: bool, reports: &Reports) -> Result<(), String> {
        reports.once(0x004E_5630, || {
            format!("0x501ED0 -> 0x4E5630 (0x6BC3F0, the disposer's table 0x16D686C; population stream, with the disposer 0x4E6110) is not ported (first: 0x{key:08X})")
        });
        let mut roads = sw.take_ambient_roads();
        let mut out = Vec::new();
        let done = {
            let (table, _, src) = roads.split();
            let mut env = MembershipEnv { roads: table, src: &src, is_client, notify: NOTIFY };
            mercs2_engine::population::unit_deleted(&mut self.spawned, &mut self.members, &mut env, key, &mut out)
        };
        sw.restore_ambient_roads(roads);
        done?;
        report_membership(reports, &out);
        // The person leaves the reactor (`0x5906A0` → `0x59AD20`; INFERRED that the exe's delete reaches it). The
        // message a leaving object of class 1 posts through `0x42BEF0` carries a word the engine does not hold.
        self.arrivals.retain(|&k| k != key);
        if self.reactor.find(key).is_some() {
            reports.once(0x0042_BEF0, || format!("the post of a leaving person's message is not ported (first: 0x{key:08X})"));
        }
        self.reactor.leave(key, &|_| None);
        reports.once(0x0058_F0F0,|| format!("0x501ED0 -> 0x58F0F0([0x1175E54], key) ([0x245F7D4], AI stream) is not ported (first: 0x{key:08X})"));
        Ok(())
    }

    /// The population tick's head after `0x502531`: the 10 Hz counter `0x4DF000` (`0x502542`, the tick's `dt`) and the
    /// grid's step `0x502547..0x50256F`. The grid's only writer `0x028D2000` is called from the AI agents' update
    /// `FUN_0058E9C0` (`0x58EE8A`: the agents in state 0x15, at most 32), which nobody has ported: reported once, and no
    /// agent raises a cell.
    pub fn tick_head(&mut self, dt: f32, reports: &Reports) -> Result<(), String> {
        let before = self.clock.ticks;
        self.clock.step(dt, TEN_HZ_LAG);
        reports.once(0x0058_EE8A, || {
            "the AI agents' update 0x58E9C0 (AI stream) is not ported: no agent in state 0x15 hands its position to the cell grid's writer 0x028D2000".into()
        });
        self.grid.tick(before, self.clock.ticks).map_err(|e| format!("0x502547: {e}"))
    }
}

/// The hero's vehicle as the driver's head reads it.
pub struct HeroVehicle {
    pub key: u32,
    /// `0x4F20D0` ([`StreamingWorld::vehicle_mode`]).
    pub mode: i32,
    /// Its chassis body's linear velocity (`ChassisBody::linvel`, the body's `+0x1A0`, which `0x430400` reads), `None`
    /// for a vehicle whose body the engine does not model.
    pub linvel: Option<[f32; 3]>,
}

/// What the driver reads of the game ([`DriverSource`]).
pub struct GameDriver<'a> {
    /// The RuntimePhysicalLink relation, borrowed per read: the creator's spawn worker writes it inside the frame.
    pub links: &'a RefCell<mercs2_core::RuntimePhysicalLinks>,
    /// The frame's view of the seat relations with the players' characters, for the driver lookup `0x5362E0` (the
    /// vehicles stream's `ScriptSeats`).
    pub seats: &'a mercs2_engine::havok::ScriptSeats,
    /// The hero, its velocity (`PlayerController::velocity`) and, while its ragdoll runs (the `PhysicsActorRagdoll` object
    /// whose byte `+0x130` is set), body 0's (`0x430400`, [`mercs2_engine::ragdoll::Ragdolls::velocity`]).
    pub hero: u32,
    pub hero_velocity: [f32; 3],
    pub hero_ragdoll: Option<[f32; 3]>,
    /// The vehicle the hero's `RuntimePhysicalLink` owner names, read before the frame borrows the streaming world.
    pub hero_vehicle: Option<HeroVehicle>,
    /// The vehicles the driver's words `[0x198D8EC + 4p]` hold, with their `SceneObject` byte `+0x1A`
    /// ([`StreamingWorld::scene_static_byte`]): the head reads it when the player has left one.
    pub left_vehicles: Vec<(u32, Result<Option<u8>, String>)>,
    pub havok_game: &'a mercs2_engine::havok::HavokGame,
    pub havok: &'a mercs2_engine::physics::hkp::HavokWorld,
    pub water: &'a mercs2_engine::water_sim::WaterWorld,
    pub reports: &'a Reports,
}

impl DriverSource for GameDriver<'_> {
    fn link_owner(&self, key: u32) -> Result<u32, String> {
        Ok(self.links.borrow().owner_of(key).unwrap_or(0))
    }
    fn driver(&self, vehicle: u32) -> Result<u32, String> {
        Ok(mercs2_engine::havok::car_driver(vehicle, &mut self.seats.clone()))
    }
    fn vehicle_mode(&self, vehicle: u32) -> Result<i32, String> {
        match &self.hero_vehicle {
            Some(h) if h.key == vehicle => Ok(h.mode),
            _ => Err(format!("0x4F20D0: vehicle 0x{vehicle:08X} is not the hero's link owner, the one the frame read")),
        }
    }
    fn disposer_on(&self) -> Result<bool, String> {
        self.reports.once(0x004E_6110, || "the disposer [[0xED3B0C]+4] bit 1 (population stream, 0x4E6110 / 0x4E6270) is not ported: off".into());
        Ok(false)
    }
    fn scene_flags(&self, key: u32) -> Result<Option<u8>, String> {
        match self.left_vehicles.iter().find(|(k, _)| *k == key) {
            Some((_, flags)) => flags.clone(),
            None => Err(format!("0x5033CE: 0x{key:08X} is not a vehicle the frame read the SceneObject byte of")),
        }
    }
    fn disposable(&self, key: u32) -> Result<bool, String> {
        self.reports.once(0x0064_9440, || format!("the Label container 0xDF8108 (\"disposable\" 0xF956736B) is not ported (first: 0x{key:08X}): no label"));
        Ok(false)
    }
    fn physics_actor(&self, key: u32) -> Result<Option<u32>, String> {
        if key == self.hero {
            return Ok(Some(HUMAN_ACTOR_KIND));
        }
        if self.hero_vehicle.as_ref().is_some_and(|h| h.key == key) {
            // every vehicle the captures' runs of 0x503020 read has an actor (P17: kinds 2 and 0xA)
            self.reports.once(0x0050_3589, || format!("the vehicle actor's kind (vtable +0xE0; vehicles stream) is not modelled (first: 0x{key:08X}): taken as not 1"));
            return Ok(Some(VEHICLE_ACTOR_KIND));
        }
        Err(format!("0x503520: the PhysicsActor of 0x{key:08X} (not the hero nor its vehicle) is not modelled by the engine"))
    }
    fn ragdoll_active(&self, key: u32) -> Result<bool, String> {
        if key == self.hero {
            return Ok(self.hero_ragdoll.is_some());
        }
        Err(format!("0x503597: the PhysicsActorRagdoll of 0x{key:08X} (not the hero) is not modelled by the engine"))
    }
    fn velocity(&self, key: u32, ragdoll: bool) -> Result<[f32; 3], String> {
        if key == self.hero {
            return match (ragdoll, self.hero_ragdoll) {
                (false, _) => Ok(self.hero_velocity),
                (true, Some(v)) => Ok(v),
                (true, None) => Err(format!("0x5035C5: the head took 0x{key:08X}'s ragdoll, which this frame did not read")),
            };
        }
        match &self.hero_vehicle {
            Some(h) if h.key == key && !ragdoll => Ok(h.linvel.unwrap_or_else(|| {
                // the engine models no body for this vehicle (vehicles stream): 0x430400's answer for an actor
                // without one, (0, 0, 0) (0x430480 / [0xB132F0])
                self.reports.once(0x0043_0400, || {
                    format!("the vehicle's physics body (vehicles stream) is not modelled (first: 0x{key:08X}): 0x430400 answers the no-body velocity (0, 0, 0)")
                });
                [0.0; 3]
            })),
            _ => Err(format!("0x5035C5: the velocity of 0x{key:08X} (ragdoll {ragdoll}) is not modelled by the engine")),
        }
    }
    fn ground(&self, x: f32, z: f32) -> Result<GroundAnswer, String> {
        self.havok_game.ground(self.havok, x, z)
    }
    fn water(&self, point: [f32; 3], flag: u8) -> Result<(bool, Option<f32>), String> {
        Ok(self.water.waterline().query_480440(point, flag))
    }
}

/// The game as the reactor and its behaviours ask it ([`ReactorWorld`], [`Bystander`]). Of the four queues only the
/// damage queue has a subscriber for the reactor; what the engine cannot answer is reported once and left out.
pub struct Street<'a> {
    pub guids: &'a RefCell<mercs2_core::GuidMap>,
    pub links: &'a RefCell<mercs2_core::RuntimePhysicalLinks>,
    /// The players' characters, in the player pool's order.
    pub players: Vec<u32>,
    pub sw: &'a StreamingWorld,
    /// The velocity of an object's body (a vehicle's); `None` for one the engine gives no velocity.
    pub velocities: &'a dyn Fn(u32) -> Option<[f32; 3]>,
    /// `RuntimeHealth +4`.
    pub healths: &'a dyn Fn(u32) -> Option<f32>,
    /// The damage queue's bit 1 handle and the slots its reader took this frame.
    pub damage_handle: u32,
    pub damage: Vec<[u8; 0x40]>,
    pub delete_queue: &'a RefCell<mercs2_core::delete_queue::DeleteQueue>,
    /// The RtAlphaAnimation list the run-out of a person puts its record on ([`mercs2_engine::alpha_anim::run_out`]).
    pub fades: &'a RefCell<mercs2_engine::alpha_anim::FadeList>,
    /// The streaming world the fade chain reads its placed rows from (`0x6B2EC0`, `0x6CF4A0`): the cell `sw` borrows.
    pub stream: &'a RefCell<mercs2_engine::game_world::StreamingWorld>,
    /// The Players container the fade chain reads its player rows from (`0x6CD820`, `0x6CD880`).
    pub players_world: &'a mercs2_engine::player::PlayerWorld,
    pub reports: &'a Reports,
    /// The orders given to bodies, for `order_bodies`.
    pub orders: Vec<(u32, Vec<Command>)>,
}

/// The reactor's queues by number ([`ReactorQueues`]): the hit ring, the weapon events, the damage queue, the destroy
/// queue.
const DAMAGE_QUEUE: usize = 2;

impl Street<'_> {
    /// `0x665AF0`.
    fn frame_of(&self, guid: u32) -> Option<LinkFrame> {
        let guids = self.guids.borrow();
        let row = guids.scene_rotation(guid).and_then(|rot| guids.scene(guid).map(|row| (row.pos, rot)));
        LinkFrame::get_transform(guids.runtime_scene(guid), row)
    }
}

impl ReactorQueues for Street<'_> {
    fn subscribe(&mut self, queue: usize) -> u32 {
        match queue {
            DAMAGE_QUEUE => return self.damage_handle,
            0 => self.reports.once(0x004B_6C50, || "the reactor's subscription to the hit ring is not wired: it does not hear a round's hit near a person".into()),
            1 => self.reports.once(0x004F_4190, || "the reactor's subscription to the weapon events is not wired: it does not hear gunfire".into()),
            _ => self.reports.once(0x004B_27D0, || "the destroy queue is not ported: the reactor does not hear of a destroyed object".into()),
        }
        0
    }
    fn unsubscribe(&mut self, _queue: usize, _handle: u32) {
        // The damage queue's handle is the game's for the whole run; a client's frame takes nothing off it.
    }
}

impl ReactorWorld for Street<'_> {
    fn players(&self) -> Vec<u32> {
        self.players.clone()
    }
    fn drain(&mut self, _handles: &[u32; 4]) -> Records {
        Records { damage: std::mem::take(&mut self.damage), ..Records::default() }
    }
    fn position(&self, guid: u32) -> Option<[f32; 3]> {
        self.frame_of(guid).map(|f| f.pos)
    }
    fn velocity(&self, guid: u32) -> Option<[f32; 3]> {
        (self.velocities)(guid)
    }
    fn link_owner(&self, guid: u32) -> Option<u32> {
        self.links.borrow().owner_of(guid)
    }
    fn projectile_74(&self, _guid: u32) -> Option<u32> {
        None
    }
    fn weapon_18(&self, _guid: u32) -> Option<u32> {
        None
    }
    fn health(&self, guid: u32) -> Option<f32> {
        (self.healths)(guid)
    }
    fn post(&mut self, _post: Post) {
        self.reports.once(0x004F_10D0, || "the post of a reaction to the players' chatter is not ported".into());
    }
    fn crowd(&mut self, _event: CrowdEvent) {
        self.reports.once(0x0044_6340, || "the push of a crowd event is not ported".into());
    }
}

impl Bystander for Street<'_> {
    fn position(&self, guid: u32) -> Option<[f32; 3]> {
        self.frame_of(guid).map(|f| f.pos)
    }
    fn rotation(&self, guid: u32) -> Option<[f32; 4]> {
        self.frame_of(guid).map(|f| f.quat)
    }
    fn velocity(&self, guid: u32) -> Option<[f32; 3]> {
        (self.velocities)(guid)
    }
    fn radius(&self, guid: u32) -> Option<f32> {
        self.sw.human_physics(guid).ok().map(|h| h.proxy_capsule_radius)
    }
    fn nearby(&self, _list: usize) -> Vec<u32> {
        self.reports.once(0x0040_2AE0, || "the three lists 0x402AE0 / 0x43CB80 / 0x435D40 are not ported: a walker gives way to nobody".into());
        Vec::new()
    }
    fn post_message(&mut self, _message: Message) {
        self.reports.once(0x004F_10D0, || "the post of a reaction to the players' chatter is not ported".into());
    }
    fn health(&self, guid: u32) -> Option<f32> {
        (self.healths)(guid)
    }
    fn bars_cower(&self, _guid: u32) -> bool {
        self.reports.once(0x0059_3FB0, || "0x593FB0 (who may not cower) is not ported: nobody is barred".into());
        false
    }
    fn delete(&mut self, guid: u32) {
        match self.delete_queue.try_borrow_mut() {
            Ok(mut q) => q.push(mercs2_core::delete_queue::DeleteRecord { guid, bytes: [0; 4] }),
            Err(_) => println!("[population] 0x4F30D0 (0x{guid:08X}): the delete queue 0x016E9778 is borrowed"),
        }
    }
    fn run_out(&mut self, guid: u32) {
        let mut render = mercs2_engine::alpha_anim::RenderFades {
            guids: self.guids,
            queue: self.delete_queue,
            stream: Some(self.stream),
            players: self.players_world,
        };
        match self.fades.try_borrow_mut() {
            Ok(mut list) => mercs2_engine::alpha_anim::run_out(&mut list, &mut render, guid),
            Err(_) => println!("[population] 0x596BD0 (0x{guid:08X}): the RtAlphaAnimation list 0x17BFD38 is borrowed"),
        }
    }
    fn command(&mut self, guid: u32, command: Command) {
        self.orders.push((guid, vec![command]));
    }
}

/// The junction build's rows outside the population: the `RoadIntersectionHint` relation `0xDF8490` is not ported (no
/// rows, reported); the link children are the `RuntimePhysicalLink` relation's.
struct GameLinks<'a> {
    links: &'a RefCell<mercs2_core::RuntimePhysicalLinks>,
    reports: &'a Reports,
}

impl IntersectionLinks for GameLinks<'_> {
    fn hints(&self, key: u32) -> Vec<[u32; 7]> {
        self.reports.once(0x0064_9A80, || format!("the RoadIntersectionHint relation 0xDF8490 (population stream) is not ported (first: junction 0x{key:08X}): no hint rows"));
        Vec::new()
    }
    fn links(&self, key: u32) -> Vec<u32> {
        self.links.borrow().attached_under(key)
    }
}

/// The road lookup `0x4DF720` over the table the creator's membership make also writes.
struct SharedLookup<'a, 'b> {
    table: &'a RefCell<&'b mut RoadTable>,
    src: &'a StreamRoads<'a>,
}

impl RoadLookup for SharedLookup<'_, '_> {
    fn lookup(&mut self, road: u32) -> Result<Option<RoadView>, String> {
        self.table.borrow_mut().lookup(self.src, road)
    }
}

/// The spawn's seams answered from the game.
struct GameSpawnSource<'a, 'b> {
    anchors: &'a Anchors,
    members: &'a mut PopMembership,
    table: &'a RefCell<&'b mut RoadTable>,
    src: &'a StreamRoads<'a>,
    sw: &'a mut StreamingWorld,
    catalog: &'a mut UnitCatalog,
    spawned: &'a mut SpawnedUnits,
    /// [`Ambient::arrivals`].
    arrivals: &'a mut Vec<u32>,
    /// The cell grid `0x4E0650` reads.
    grid: &'a CellGrid,
    /// The road members' chassis velocities `0x551C60` reads.
    member_velocities: &'a std::collections::BTreeMap<u32, [f32; 3]>,
    reports: &'a Reports,
    is_client: bool,
    net_enabled: bool,
}

/// The despawn walk's seams answered from the game.
struct GameDespawn<'a, 'b> {
    anchors: &'a Anchors,
    src: &'a StreamRoads<'b>,
    sw: &'a StreamingWorld,
    /// The deferred delete queue `0x016E9778`.
    queue: &'a RefCell<mercs2_core::delete_queue::DeleteQueue>,
}

impl DespawnSource for GameDespawn<'_, '_> {
    fn transform(&mut self, key: u32) -> Result<Option<[f32; 3]>, String> {
        Ok(self.src.transform(key).map(|(pos, _)| pos))
    }
    fn labelled(&mut self, key: u32) -> Result<bool, String> {
        Ok(self.sw.has_label(key, LABEL_KEEP))
    }
    fn out_of_view(&mut self, sphere: [f32; 4]) -> Result<bool, String> {
        Ok(self.anchors.out_of_view(sphere))
    }
    /// `0x4F30D0` with `{key, 0, 0, 0, 0}` (`0x50219F`): the step's consumer `0x4F2BB0` → `0x4F2A90` destroys the unit and
    /// its listener `0x501ED0` takes it out of the population ([`Ambient::unit_deleted`]).
    fn delete(&mut self, key: u32) -> Result<(), String> {
        let mut q = self.queue.try_borrow_mut().map_err(|_| format!("0x4F30D0 (0x{key:08X}): the delete queue 0x016E9778 is borrowed"))?;
        q.push(mercs2_core::delete_queue::DeleteRecord { guid: key, bytes: [0; 4] });
        println!("[population] despawn 0x{key:08X} queued (0x4F30D0)");
        Ok(())
    }
}

impl SpawnSource for GameSpawnSource<'_, '_> {
    fn members_near(&mut self, point: [f32; 3], lane: i32, _side: i32, road: u32, max: f32) -> Result<u32, String> {
        // 0x50AF67: the max count 1 (`push 1`)
        self.members.members_near(self.src, point, lane, road, max, 1)
    }
    fn out_of_view(&mut self, sphere: [f32; 4]) -> Result<bool, String> {
        Ok(self.anchors.out_of_view(sphere))
    }
    fn vehicle_ahead(&mut self, point: [f32; 3], lane: i32, direction: i32, t: f32, road: u32) -> Result<Option<(f32, f32)>, String> {
        // 0x508D1A: 0x551C60(point, 0, lane, direction, t, road, &, &gap, &speed, &, 0)
        let q = AheadQuery { point, skip: 0, lane, direction, t, road, mode: 0 };
        let (velocities, reports) = (self.member_velocities, self.reports);
        let mut velocity = |key: u32| -> Result<Option<[f32; 3]>, String> {
            // 0x432740: every member the captures' runs reached has an actor (P26); the engine models a body only for a
            // car's chassis, so another member answers 0x430400's no-body velocity (0, 0, 0)
            Ok(Some(velocities.get(&key).copied().unwrap_or_else(|| {
                reports.once(0x0043_2740, || {
                    format!("the actor of road member 0x{key:08X} has no body the engine models (vehicles stream): 0x430400 answers the no-body velocity (0, 0, 0)")
                });
                [0.0; 3]
            })))
        };
        let a = self.members.vehicle_ahead(self.src, &mut velocity, &q).map_err(|e| format!("0x551C60: {e}"))?;
        Ok(match (a.key, a.distance) {
            (0, _) => None,
            (_, Some(gap)) => Some((a.speed, gap)),
            (key, None) => return Err(format!("0x551C60: 0x{key:08X} answered without its distance")),
        })
    }
    fn cell_blocked(&mut self, point: [f32; 3]) -> Result<bool, String> {
        Ok(self.grid.blocked(point))
    }
    fn box_blocked(&mut self, min: [f32; 3], max: [f32; 3]) -> Result<bool, String> {
        self.reports.once(0x0040_42B0, || format!("the world AABB query (physics) is not ported (first: {min:?}..{max:?}): no hit"));
        Ok(false)
    }
    fn region_lists(&mut self, point: [f32; 3]) -> Result<Option<[u32; 2]>, String> {
        Ok(self.sw.region_lists_at(point))
    }
    fn draw_unit(&mut self, list: u32, rng: &mut Lcg) -> Result<u32, String> {
        self.catalog.draw(list, rng)
    }
    fn create(&mut self, s: &AmbientSpawn) -> Result<u32, String> {
        create(self, s)
    }
}

/// The creator `FUN_0050AC70` (stack &frame, `ret 4`): a client creates nothing; the unit `+0x3C` must be a template
/// key (negative); the spawn worker `0x674660` = `0x2485F30` with flags 5 ([`StreamingWorld::spawn_ambient`]); the
/// `SceneObject` bits ([`StreamingWorld::or_scene_bits`]); the "disposable" label and the `InitialVelocity` row
/// (reported, unported); the membership make
/// `0x504680`; `0x501580` and the people rows (reported); with `[0xDFBD74]` the net registration `0x6B2E60` (reported);
/// the spawned list `0x4E8EB0`. The key.
fn create(c: &mut GameSpawnSource, s: &AmbientSpawn) -> Result<u32, String> {
    if c.is_client {
        return Ok(0);
    }
    if s.w64 as i32 >= 0 {
        return Ok(0);
    }
    let key = c.sw.spawn_ambient(s.w64, s.pos, s.quat, CREATE_FLAGS).map_err(|e| format!("0x50ACA3: {e}"))?;
    // 0x50ACAE..0x50ACC6: the row (no row: 0, `je 0x50AC84`), `+0x1A |= 2`, `+0x18 |= 0x4000`
    let row = c.sw.or_scene_bits(key, mercs2_core::SCENE_1A_SPAWNED, mercs2_core::SCENE_18_PRIORITY).map_err(|e| format!("0x50ACBC: {e}"))?;
    if !row {
        return Ok(0);
    }
    c.reports.once(0x0050_ACE0, || format!("the Label container 0xDF8108 (\"disposable\" 0xF956736B) is not ported (first: 0x{key:08X}): no label"));
    if s.bytes[0] != 0 {
        c.reports.once(0x0050_AD4F, || format!("the InitialVelocity component 0x17BBFF8 (population stream) is not ported (first: 0x{key:08X} velocity {:?}): no row", s.velocity));
    }
    let direction = if s.bytes[2] != 0 { s.side.wrapping_neg() } else { s.side };
    let at = MemberAt { road: s.road, lane: s.lane, lane2: s.lane, t: s.t, side: s.w58, kind: u8::from(s.bytes[3] == 0), last: 0, direction };
    let mut out = Vec::new();
    {
        let mut table = c.table.borrow_mut();
        let mut env = MembershipEnv { roads: &mut table, src: c.src, is_client: c.is_client, notify: NOTIFY };
        c.members.make(&mut env, key, &at, &mut out).map_err(|e| format!("0x50AD88: {e}"))?;
    }
    report_membership(c.reports, &out);
    c.reports.once(0x0050_1580, || format!("0x501580 (the component 0x17BFA30 insert through [0x244FDF0], population stream) is not ported (first: 0x{key:08X})"));
    if s.bytes[3] != 0 {
        // `0x50ADA0..0x50ADBE`: a person without a `MeleeCombatant` row is asked to be of kind 3 (`0x58F200`), the
        // reactor's kind.
        if c.sw.melee_combatant(key).is_none() {
            c.arrivals.push(key);
        }
        c.reports.once(0x0050_ADA1, || format!("the people rows 0x17BC868 / 0x17BD1C8 and 0x58F960 (population stream) are not ported (first: 0x{key:08X} unit 0x{:08X})", s.w64));
    }
    if c.net_enabled {
        c.reports.once(0x006B_2E60, || format!("the net registration 0x6B2E60 (online stream) is not ported (first: 0x{key:08X})"));
    }
    c.spawned.push(key);
    println!(
        "[population] spawn {} template 0x{:08X} key 0x{key:08X} at ({:.2}, {:.2}, {:.2}) road 0x{:08X} lane {}",
        if s.bytes[3] != 0 { "person" } else { "vehicle" },
        s.w64,
        s.pos[0],
        s.pos[1],
        s.pos[2],
        s.road,
        s.lane
    );
    Ok(key)
}

/// The membership consumer's hand-offs: the ECS notifies are unported (reported once); the `RtPathMember` calls are
/// kept in the population's own rows.
fn report_membership(reports: &Reports, events: &[MembershipEvent]) {
    for e in events {
        match *e {
            MembershipEvent::Added { member, type_word } => {
                reports.once(0x0066_5590, || format!("the ECS add notify (ECS, unported) of 0x{member:08X} type {type_word}"));
            }
            MembershipEvent::Removed { member, type_word } => {
                reports.once(0x0066_56D0, || format!("the ECS remove notify (ECS, unported) of 0x{member:08X} type {type_word}"));
            }
            MembershipEvent::PathInsert { .. } | MembershipEvent::PathErase { .. } => {}
        }
    }
}

/// The placer's spawn `0x50AEC0` over the game's seams.
struct GameSpawner<'a, 'b> {
    inputs: SpawnInputs,
    state: &'a mut SpawnState,
    src: &'a StreamRoads<'a>,
    source: GameSpawnSource<'a, 'b>,
}

impl AmbientSpawner for GameSpawner<'_, '_> {
    fn spawn(&mut self, s: &mut AmbientSpawn, rng: &mut Lcg) -> Result<bool, String> {
        let args = SpawnArgs::of(s);
        Ok(spawn(s, &args, &self.inputs, self.state, self.src, &mut self.source, rng)? != 0)
    }
}

/// What the frame reads besides the population's own state.
pub struct AmbientFrame<'a> {
    pub anchors: &'a Anchors,
    pub dt: f32,
    pub sw: &'a mut StreamingWorld,
    pub junctions: &'a mut RoadIntersections,
    pub catalog: &'a mut UnitCatalog,
    pub driver: &'a GameDriver<'a>,
    pub links: &'a RefCell<mercs2_core::RuntimePhysicalLinks>,
    /// The road members' chassis velocities (`ChassisBody::linvel`), for the vehicle-ahead query `0x551C60`.
    pub member_velocities: &'a std::collections::BTreeMap<u32, [f32; 3]>,
    /// The deferred delete queue `0x016E9778` the despawn walk's `0x4F30D0` pushes into (the engine's one queue, whose
    /// consumer `0x4F2BB0` runs later in the step).
    pub delete_queue: &'a RefCell<mercs2_core::delete_queue::DeleteQueue>,
    pub rng: &'a mut Lcg,
    /// `[0xDFBD77]` and `[0xDFBD74]`.
    pub is_client: bool,
    pub net_enabled: bool,
    pub reports: &'a Reports,
}

impl Ambient {
    /// The population tick's block after the region select (`0x502629..0x50263D`): the driver `0x503020` (its route
    /// fills, look-aheads, membership calls and hand-offs in order), the despawn walk `0x502280`, the density `0x5051A0`
    /// through the placer and the spawn, `0x50AC20` → `0x4F2990` (reported).
    pub fn tick(&mut self, mut f: AmbientFrame) -> Result<(), String> {
        let mut roads = f.sw.take_ambient_roads();
        let out = self.tick_with(&mut roads, &mut f);
        f.sw.restore_ambient_roads(roads);
        out
    }

    fn tick_with(&mut self, roads: &mut AmbientRoads, f: &mut AmbientFrame) -> Result<(), String> {
        let (table, active, src) = roads.split();
        let anchors = f.anchors;
        let reports = f.reports;
        // 0x503020
        let views = anchors.views();
        let inp = DriverInputs {
            players: anchors.players,
            views,
            keys: anchors.keys,
            positions: anchors.positions,
            eyes: anchors.region.eye,
            view_blocks: std::array::from_fn(|n| anchors.view_words(n)),
        };
        let frame = {
            let mut w = DriverWorld { roads: &mut *table, road_src: &src, active, members: &mut self.members, src: f.driver, is_client: f.is_client, notify: NOTIFY };
            ambient_driver(&mut self.driver, &inp, &mut w).map_err(|e| format!("0x503020: {e}"))?
        };
        let mut look_ahead = anchors.region.look_ahead;
        let mut turned = [0u32; MAX_PLAYERS];
        for ev in &frame.events {
            match *ev {
                DriverEvent::Clear(l) => {
                    let list = self.routes.get_mut(l).ok_or_else(|| format!("0x503020: route list {l} past {LIST_SLOTS}"))?;
                    list.entries.clear();
                    list.order.clear();
                }
                DriverEvent::Fill(l, req) => {
                    let list = self.routes.get_mut(l).ok_or_else(|| format!("0x4DFCC0: route list {l} past {LIST_SLOTS}"))?;
                    let (pool, lines) = f.sw.regions_and_lines();
                    let game_links = GameLinks { links: f.links, reports };
                    let mut jr = JunctionRows { rows: &mut *f.junctions, source: &src, links: &game_links, pool, lines: &lines, added: Vec::new() };
                    let mut lookup = TableLookup { table: &mut *table, source: &src };
                    fill_route(list, &mut lookup, &mut jr, f.is_client, req).map_err(|e| format!("0x4DFCC0: {e}"))?;
                    for key in jr.added {
                        reports.once(0x0066_5590, || format!("the ECS add notify (ECS, unported) of junction 0x{key:08X}"));
                    }
                }
                DriverEvent::Turned { player, look_ahead: p } => {
                    look_ahead[player] = p;
                    turned[player] = 1;
                }
                DriverEvent::Membership(m) => report_membership(reports, &[m]),
                DriverEvent::DisposerRemove { vehicle } | DriverEvent::DisposerAdd { vehicle } => {
                    reports.once(0x004E_6110, || format!("the disposer 0x4E6110 / 0x4E6270 (population stream) is not ported (first: 0x{vehicle:08X})"));
                }
                DriverEvent::InitialVelocityRemove { vehicle, .. } => {
                    reports.once(0x0050_346E, || format!("the InitialVelocity component 0x17BC010 (population stream) is not ported (first removal: 0x{vehicle:08X})"));
                }
            }
        }
        // 0x502280: the flags and look-ahead points as the driver left them; [0x1175D70] as the last frame's density
        // update wrote it (0x5051A0 runs after this)
        let dinp = DespawnInputs { views, eyes: anchors.region.eye, look_ahead, turned, sparse: self.density.sparse };
        reports.once(0x0050_21A3, || {
            "the despawn object's key set +0x1028 and list A +0x10 ([0x1175D7C]; their writers, code indexing off [0x1175D7C] at 0x5436xx..0x550Exx, are not read; population stream): empty, so every key reads the miss value 0 (no mode 3)".into()
        });
        let mut gone = GameDespawn { anchors, src: &src, sw: &*f.sw, queue: f.delete_queue };
        despawn_tick(&mut self.spawned, &dinp, &mut gone).map_err(|e| format!("0x502280: {e}"))?;
        // 0x5051A0
        let dinp = DensityInputs {
            players: anchors.players as i32,
            focus: views as i32,
            desired_vehicles: self.desired_vehicles,
            desired_people: self.desired_people,
            live_vehicles: self.members.lists[VEHICLE_KIND].count as i32,
            live_people: self.members.lists[PEOPLE_KIND].count as i32,
            mode: self.driver.mode,
            range: self.driver.heights,
            band: self.driver.speed_along,
            crowd: self.driver.height_min,
            people_off: 0,
            dt: f.dt,
        };
        reports.once(0x00ED_27B4, || "[0xED27B4] (the people-off word; writers 0x4D7558, 0x4D925A.. not ported): 0, the image's and both captures' value".into());
        let sinp = SpawnInputs {
            views,
            eyes: anchors.region.eye,
            look_ahead,
            turned,
            view_angle: anchors.view_angle,
            flag: u32::from(sparse_flag(&dinp)),
            camera_test: false,
            camera: [0.0; 3],
            grid: self.grid.enabled != 0,
            alternate_create: false,
        };
        let table = RefCell::new(table);
        let mut lookup = SharedLookup { table: &table, src: &src };
        let source = GameSpawnSource {
            anchors,
            members: &mut self.members,
            table: &table,
            src: &src,
            sw: &mut *f.sw,
            catalog: &mut *f.catalog,
            spawned: &mut self.spawned,
            arrivals: &mut self.arrivals,
            grid: &self.grid,
            member_velocities: f.member_velocities,
            reports,
            is_client: f.is_client,
            net_enabled: f.net_enabled,
        };
        let mut spawner = GameSpawner { inputs: sinp, state: &mut self.spawn, src: &src, source };
        let mut placer = RoutePlacer { lists: &self.routes, cursor: &mut self.cursor, roads: &mut lookup, spawner: &mut spawner };
        density_update(&dinp, &mut self.density, f.rng, &mut placer).map_err(|e| format!("0x5051A0: {e}"))?;
        // 0x50AC20 -> [0x245F110] = 0x4F2990
        reports.once(0x004F_2990, || "0x50AC20 -> 0x4F2990 (population stream, next part) is not ported".into());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    //! The driver `0x503020` over [`GameDriver`]'s answers in the play situations that used to stop the population
    //! tick: the hero's death ragdoll, the hero driving a vehicle the engine models no body for, and a vehicle whose
    //! `Label` rows hold `0x655C39E6`. Each runs the whole driver and must come through.

    use super::*;
    use mercs2_engine::population::{ActiveRoads, PathSpline, RoadContainer, RoadSource, RoadTable};

    const HERO: u32 = 0x0000_1234;
    const CAR: u32 = 0x4000_0051;

    /// No roads, no transforms: the driver's road reads all answer none.
    struct NoRoads;

    impl RoadSource for NoRoads {
        fn own_row(&self, _: RoadContainer, _: u32) -> Option<&[u32]> {
            None
        }
        fn template_of(&self, _: u32) -> u32 {
            0
        }
        fn transform(&self, _: u32) -> Option<([f32; 3], [f32; 4])> {
            None
        }
        fn path(&self, _: u32) -> Option<&PathSpline> {
            None
        }
    }

    /// One player (the hero, at the origin, its view block all zero) through the whole driver with `driver`'s answers.
    fn run(driver: &GameDriver) -> Result<DriverState, String> {
        let inp = DriverInputs {
            players: 1,
            views: 1,
            keys: [HERO, 0, 0],
            positions: [[0.0; 3]; MAX_PLAYERS],
            eyes: [[0.0; 3]; MAX_PLAYERS],
            view_blocks: [[0.0; mercs2_engine::population::VIEW_WORDS]; MAX_PLAYERS],
        };
        let mut st = DriverState::default();
        let mut table = RoadTable::new();
        let active = ActiveRoads::default();
        let mut members = Ambient::new().members;
        let mut w = DriverWorld { roads: &mut table, road_src: &NoRoads, active: &active, members: &mut members, src: driver, is_client: false, notify: NOTIFY };
        ambient_driver(&mut st, &inp, &mut w)?;
        Ok(st)
    }

    struct World {
        links: RefCell<mercs2_core::RuntimePhysicalLinks>,
        havok_game: mercs2_engine::havok::HavokGame,
        havok: mercs2_engine::physics::hkp::HavokWorld,
        water: mercs2_engine::water_sim::WaterWorld,
        reports: Reports,
        seats: mercs2_engine::havok::ScriptSeats,
    }

    impl World {
        /// With `driving`, the hero sits in [`CAR`]'s driver seat (its `RuntimePhysicalLink` owner).
        fn new(driving: bool) -> World {
            const SEAT: u32 = 0x4000_0052;
            let mut links = mercs2_core::RuntimePhysicalLinks::new();
            let mut rows = Vec::new();
            if driving {
                links.insert(CAR, HERO, 0, mercs2_core::LinkRecord::attached_at(0, HERO));
                rows.push((CAR, SEAT, Some(mercs2_engine::havok::SEAT_IS_DRIVER), vec![(HERO, 0)]));
            }
            World {
                links: RefCell::new(links),
                havok_game: Default::default(),
                havok: Default::default(),
                water: Default::default(),
                reports: Reports::default(),
                seats: mercs2_engine::havok::ScriptSeats::of_rows(&rows, &[HERO]),
            }
        }

        fn driver(&self, hero_ragdoll: Option<[f32; 3]>, hero_vehicle: Option<HeroVehicle>) -> GameDriver<'_> {
            GameDriver {
                links: &self.links,
                seats: &self.seats,
                hero: HERO,
                hero_velocity: [0.5, 0.0, -0.5],
                hero_ragdoll,
                hero_vehicle,
                left_vehicles: Vec::new(),
                havok_game: &self.havok_game,
                havok: &self.havok,
                water: &self.water,
                reports: &self.reports,
            }
        }
    }

    #[test]
    fn a_ragdolling_hero_reads_its_ragdolls_velocity() {
        let w = World::new(false);
        let st = run(&w.driver(Some([1.0, -2.0, 3.0]), None)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(st.velocity[0], [1.0, -2.0, 3.0]);
        let st = run(&w.driver(None, None)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(st.velocity[0], [0.5, 0.0, -0.5], "on foot: the hero's own velocity");
    }

    #[test]
    fn a_vehicle_without_a_modelled_body_answers_no_velocity_and_reports() {
        let w = World::new(true);
        let car = HeroVehicle { key: CAR, mode: 6, linvel: None };
        let st = run(&w.driver(None, Some(car))).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((st.vehicles[0], st.velocity[0]), (CAR, [0.0; 3]));
        assert!(w.reports.0.borrow().contains(&0x0043_0400), "the no-body answer is reported");
        let car = HeroVehicle { key: CAR, mode: 6, linvel: Some([4.0, 0.0, 1.0]) };
        let st = run(&w.driver(None, Some(car))).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(st.velocity[0], [4.0, 0.0, 1.0], "with a chassis body: its velocity");
    }

    #[test]
    fn a_vehicle_labelled_0x655c39e6_drives_in_mode_4() {
        let w = World::new(true);
        let mode = mercs2_engine::population::label_mode(&[0x02C6_FE82, 0x655C_39E6]).0;
        assert_eq!(mode, 4);
        let car = HeroVehicle { key: CAR, mode, linvel: Some([0.0; 3]) };
        let st = run(&w.driver(None, Some(car))).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((st.vehicles[0], st.mode[0]), (CAR, 4));
    }
}
