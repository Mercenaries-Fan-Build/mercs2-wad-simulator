//! The minds of the soldiers in the world: what [`crate::ai::mind::Mind`] is told of it each step, and what its orders do to
//! a person's body and weapon. The orders go where the player's pad sends his: the body through
//! [`crate::locomotion::BodyOrders`] into the character step, the trigger through [`crate::combat::firing`].
//!
//! The exe thinks for its agents at `0x58E9C0`, in the AI update the frame runs at `0x4C978B`, right after the sweep of the
//! agents' records (`0x58D6F0`); the frame's weapon pass comes later, so a shot leaves in the step its trigger goes down.
//! It thinks for as many agents a frame as fit in 4 ms (`0xD17A88`); here every agent thinks every step.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use mercs2_core::glam::{Quat, Vec3};
use mercs2_core::random::Lcg;
use mercs2_core::{CastShape, Entity, GuidMap, PhysicsQuery, Transform, World, WorldRay, WorldRayQuery, WorldShapeCast, WorldShapeCastQuery};

use crate::ai::agent::{Agent, ANCHOR_LOCK_LIFT, KIND_ON_FOOT};
use crate::ai::cover::{self, Claims, Cover, Covering};
use crate::ai::fight::WeaponFacts;
use crate::ai::mind::{entrance_worth, seat_worth, Command, MindWorld, Own, Person, Shot, ThrownFacts, WayIn};
use crate::ai::nav::{EntityTransform, FOLLOW_FOLLOWED};
use crate::ai::place::{event, Anchor, PLAIN_SPEEDS};
use crate::ai::planner::StartFacts;
use crate::ai::search::{facing, steps_a_frame, ObjectBox, Struck, WayWorld, GOAL_LAYERS, WAY_LAYERS};
use crate::ai::stimulus::Shows;
use crate::combat::components::{RuntimeInventory, RuntimeWeapon};
use crate::combat::firing;
use crate::combat::reload::{self, ReloadPorts};
use crate::entrance_use::{vehicle_upright, FLAG_HIJACK_ONLY, FLAG_LADDER};
use crate::game_world::{rider_state, HardpointLookup, StreamingWorld};
use crate::havok::{HavokGame, WorldRays, WorldShapeCasts};
use crate::locomotion::BodyOrders;
use crate::player::{LocomotionInput, Stance};
use crate::subscriber_queue::LinkEvent;
use mercs2_physics::hkp::broadphase::BroadphaseHandle;
use mercs2_physics::hkp::character::HumanPhysicsActor;
use mercs2_physics::hkp::HavokWorld;

/// The seat kind of a gun seat ([`crate::ai::SeatController::Weapon`]).
pub const SEAT_GUN_KIND: u8 = 7;

/// Whether a seated agent of this seat kind holds the seat's gun as his weapon: a gunner (`SEAT_GUN_KIND`) and the
/// helicopter pilot (`heli::PILOT_KIND`, whose target list `0x54B1D0` indexes by `[agent+0x4E8]`).
pub fn seat_has_gun(kind: u8) -> bool {
    kind == SEAT_GUN_KIND || kind == crate::ai::heli::PILOT_KIND
}

/// The eyes' height over the feet (`0xBEAE28`, added to the place of the agent at `0x562C7C`).
const EYES: f32 = 1.3;
/// The hard point of someone's model that is looked at and aimed at (`Perception` `HardPoint` of every human template
/// read), and its height over the feet of one whose model has none yet (the original's aim at the standing hero:
/// 1.66 over ground at 0.06, scene `ai/soldier_fights`).
const AIM_POINT: u32 = 0x705C_4508;
const AIM_HEIGHT: f32 = 1.6;
/// `Perception` and `Stimulus` of "VZ Soldier": what someone without a record of his own sees and shows. INFERRED.
const PLAIN_EYES: [f32; 3] = [1.0, 1.0, 180.0];
const PLAIN_SIGHT: [f32; 2] = [90.0, 2.5];
/// How wide a vehicle without a box is taken (`0xBEAA5C`, `0xB92874`), and from how far an entrance without a record is
/// used (`0x54BC02`).
const VEHICLE_WIDE: f32 = 4.0;
const ENTRANCE_REACH: f32 = 2.0;
/// The states of someone on his way into a seat.
const ENTERS: [u32; 5] = [rider_state::ENTER_CLIMB, rider_state::ENTER_OPEN_DOOR_NO_DOOR, rider_state::ENTER_OPEN_DOOR_DOOR, rider_state::ENTER_CLOSE_DOOR, rider_state::ENTER_8];

/// Someone on his feet, as the minds see him.
struct Body {
    guid: u32,
    entity: Entity,
    pos: Vec3,
    /// [`AIM_POINT`] in the world.
    point: Vec3,
    rotation: Quat,
    facing: Vec3,
    faction: u32,
    sight: [f32; 2],
    dead: bool,
    seated: bool,
    /// How high the middle of his standing body is.
    middle: f32,
    velocity: Vec3,
}

/// Someone faster than this (the square) moves (x360 `FUN_822BBAB8`, `0x820DABDC`).
const MOVES: f32 = 0.25;

/// Less of a magazine than this is little (`0xB9C328`).
const LOW_MAGAZINE: f32 = 0.15;
/// The layers of the rays between a place behind something and the enemy (`0x560ED0`).
const COVER_LAYERS: u32 = 0x6008_651E;

/// What a mind may ask of the world while it thinks ([`MindWorld`]).
pub struct Asks<'a> {
    /// The bodies, and whose they are.
    pub havok: &'a HavokWorld,
    pub game: &'a HavokGame,
    /// The game's random numbers (`0xDFCBAC`).
    pub rng: &'a RefCell<Lcg>,
    /// What has been reported, by address.
    pub reported: &'a mut BTreeSet<u32>,
    /// [`crate::ai::AiWorld::claims`], while the agents think.
    pub claims: Claims,
    /// [`crate::ai::AiWorld::throw_wait`], while the agents think.
    pub throw_wait: f32,
    /// What the people who are seated ride in, by their guid (`0x588B20`), while the agents think.
    pub vehicles: BTreeMap<u32, u32>,
    /// The players' characters, and the gait of each.
    pub players: BTreeMap<u32, u8>,
    /// [`crate::ai::AiWorld::drop_zones`], which `HeliLand` asks while the agents think.
    pub drop_zones: std::rc::Rc<RefCell<crate::ai::drop_zone::DropZoneQueue>>,
    /// The joined players' cameras ([`crate::script_host::GameScriptHost::viewers`]).
    pub viewers: Vec<crate::ai::fight::Viewer>,
}

/// The layers that stop a step aside (`0x560A64`), and the box swept for it.
const STEP_LAYERS: u32 = 0x6008_651C;
const STEP_BOX: Vec3 = Vec3::new(0.5, 1.3, 0.1);
/// The box of a person on his feet (`inner + 0x2A0`..`+0x2B4`, read live of a VZ soldier, scene `ai/soldier_goes_around`).
const PERSON_MIN: Vec3 = Vec3::new(-0.25, 0.0, -0.25);
const PERSON_MAX: Vec3 = Vec3::new(0.25, 1.8, 0.25);

impl Asks<'_> {
    fn kind_of(&self, guid: u32) -> i32 {
        self.game.links.owner_links(guid).first().and_then(|&h| self.game.links.get_handle(h)).map_or(0, |l| l.owner.type_id)
    }

    /// A box of `size` moved from one point to the other, looking the way it goes. A query the port cannot answer is
    /// reported once, by `asker`.
    fn box_cast(&mut self, size: Vec3, quat: Quat, from: Vec3, to: Vec3, layers: u32, ignore: &[u32], any_hit: bool, asker: u32) -> Result<Option<Struck>, ()> {
        let cast = WorldShapeCast { shape: CastShape::Box { half_extents: size * 0.5 }, position: from, rotation: quat.to_array(), end: to, layer_mask: layers, ignore, any_hit };
        match (WorldShapeCasts { world: self.havok, links: &self.game.links }).shape_cast(&cast) {
            Ok(hit) => Ok(hit.map(|h| Struck { point: h.point, fraction: h.fraction, owner: h.owner_guid, kind: self.kind_of(h.owner_guid) })),
            Err(e) => {
                if self.reported.insert(asker) {
                    println!("[mind] 0x{asker:X}: a box cast has no answer: {e}");
                }
                Err(())
            }
        }
    }
}

impl WayWorld for Asks<'_> {
    /// `0x414DE0`. Without an answer nothing is in the way.
    fn sweep(&mut self, size: Vec3, quat: Quat, from: Vec3, to: Vec3, ignore: u32) -> Option<Struck> {
        self.box_cast(size, quat, from, to, WAY_LAYERS, &[ignore], false, 0x0041_4DE0).ok().flatten()
    }

    fn ray(&mut self, from: Vec3, to: Vec3, layers: u32, ignore: u32) -> Option<Struck> {
        // A helicopter's winch cargo is passed over with it: the exe's pilot probes with the record's cargo (`+0xBC`) in
        // the query's list of what to pass (`0x56C590`: `0x414E80` with two, the helicopter and the cargo), and the
        // ground ray passes it too (`0x55693E`). DEPARTURE: every ray asked for the helicopter does.
        let cargo = self.game.winches.borrow().owners.get(&ignore).map_or(0, |w| w.cargo);
        let ignored = [ignore, cargo];
        let ignore = if cargo != 0 { &ignored[..] } else { &ignored[..1] };
        match (WorldRays { world: self.havok, game: self.game }).cast_ray(&WorldRay { from, to, layer_mask: layers, ignore, any_hit: false }) {
            Ok(hit) => hit.map(|h| Struck { point: h.point, fraction: h.fraction, owner: h.owner_guid, kind: h.owner_kind }),
            Err(e) => {
                if self.reported.insert(0x0057_B930) {
                    println!("[mind] 0x57B930: a ray for a way has no answer: {e}");
                }
                None
            }
        }
    }

    /// The box of what he would go round by, at its first body; someone's at his feet, upright.
    fn object(&mut self, guid: u32) -> Option<ObjectBox> {
        let links = self.game.links.owner_links(guid);
        let of = |b: [f32; 6]| (Vec3::new(b[0], b[1], b[2]), Vec3::new(b[3], b[4], b[5]));
        match *links.first()? {
            BroadphaseHandle::Entity(b) => {
                let (pos, quat) = self.havok.motion(b).transform();
                let (min, max) = of(self.havok.object_box(links, false));
                Some(ObjectBox { pos, quat, min, max })
            }
            BroadphaseHandle::Phantom(_) => {
                let (min, max) = of(self.havok.object_box(links, true));
                let pos = ((min + max) * 0.5).with_y(min.y);
                Some(ObjectBox { pos, quat: Quat::IDENTITY, min: min - pos, max: max - pos })
            }
        }
    }

    /// STAND-IN: the port has no water the AI can ask about.
    fn water(&mut self, _: Vec3) -> Option<f32> {
        None
    }

    /// STAND-IN: the `AiHintNode` records are not read in the port.
    fn hints(&mut self, _: u32) -> Vec<(u32, Vec3)> {
        self.unported("the water and the hint nodes of the search for a way", 0x57_F75E);
        Vec::new()
    }
}

impl Asks<'_> {
    /// `0x564A00` (x360 `FUN_822CBA38`): the objects within `reach` of a spot that carry hints.
    fn covering(&mut self, stream: &StreamingWorld, middle: Vec3, reach: f32) -> Vec<Covering> {
        let handles = match self.havok.in_aabb((middle - Vec3::splat(reach)).to_array(), (middle + Vec3::splat(reach)).to_array()) {
            Ok(handles) => handles,
            Err(e) => {
                if self.reported.insert(0x0056_4A00) {
                    println!("[mind] 0x564A00: the search for a place behind something has no answer: {e}");
                }
                return Vec::new();
            }
        };
        let mut met = BTreeSet::new();
        let guids: Vec<u32> = handles.iter().filter_map(|&h| self.game.links.get_handle(h).map(|l| l.owner.guid)).filter(|&g| met.insert(g)).collect();
        guids
            .into_iter()
            .filter_map(|guid| {
                let hints = stream.cover_hints(guid);
                (!hints.is_empty()).then(|| Some(Covering { guid, object: self.object(guid)?, hints: hints.to_vec() }))?
            })
            .collect()
    }
}

impl MindWorld for Asks<'_> {
    fn throw_wait(&mut self) -> &mut f32 {
        &mut self.throw_wait
    }

    /// `0x409AE0`. A failed query is no free way.
    fn free(&mut self, own: u32, target: u32, from: Vec3, to: Vec3) -> bool {
        self.box_cast(STEP_BOX, facing(to - from), from, to, STEP_LAYERS, &[own, target], true, 0x0040_9AE0) == Ok(None)
    }

    /// Without an answer nothing is seen.
    fn sees(&mut self, own: u32, target: u32, from: Vec3, to: Vec3) -> bool {
        let ray = WorldRay { from, to, layer_mask: COVER_LAYERS, ignore: &[own, target], any_hit: true };
        match (WorldRays { world: self.havok, game: self.game }).cast_ray(&ray) {
            Ok(hit) => hit.is_none(),
            Err(e) => {
                if self.reported.insert(0x0056_0ED0) {
                    println!("[mind] 0x560ED0: a ray from behind something has no answer: {e}");
                }
                false
            }
        }
    }

    /// The struck link's owner against `target`'s owner of the map `0x17BF8A0` (`0x432740`): the owner of its first link.
    /// Without an answer he does not see him.
    fn melee_sight(&mut self, target: u32, from: Vec3, to: Vec3) -> bool {
        let ray = WorldRay { from, to, layer_mask: GOAL_LAYERS, ignore: &[], any_hit: false };
        match (WorldRays { world: self.havok, game: self.game }).cast_ray(&ray) {
            Ok(None) => true,
            Ok(Some(hit)) => {
                let owner = self.game.links.owner_links(target).first().and_then(|&h| self.game.links.get_handle(h)).map(|l| (l.owner.guid, l.owner.type_id));
                owner == Some((hit.owner_guid, hit.owner_kind))
            }
            Err(e) => {
                if self.reported.insert(0x0057_B650) {
                    println!("[mind] 0x57B650: the melee's ray to whom he fights has no answer: {e}");
                }
                false
            }
        }
    }

    /// Without an answer nothing is in the way.
    fn in_the_way(&mut self, own: u32, target: u32, from: Vec3, to: Vec3) -> Option<Struck> {
        let within = |guid: u32| self.vehicles.get(&guid).copied().unwrap_or(guid);
        let ignore = [own, target, within(own), within(target)];
        match (WorldRays { world: self.havok, game: self.game }).cast_ray(&WorldRay { from, to, layer_mask: GOAL_LAYERS, ignore: &ignore, any_hit: false }) {
            Ok(hit) => hit.map(|h| Struck { point: h.point, fraction: h.fraction, owner: h.owner_guid, kind: h.owner_kind }),
            Err(e) => {
                if self.reported.insert(0x0056_2E51) {
                    println!("[mind] 0x562E51: the ray to whom he aims at has no answer: {e}");
                }
                None
            }
        }
    }

    fn claim(&mut self, own: u32, cover: &Cover, worth: f32) -> bool {
        self.claims.claim(own, cover.object, cover.at, worth)
    }

    fn claim_seat(&mut self, own: u32, seat: u32, worth: f32, time: f32) -> bool {
        self.claims.claim_for(own, seat, Vec3::ZERO, worth, time)
    }

    fn unit(&mut self) -> f32 {
        self.rng.borrow_mut().next_unit()
    }

    fn draw(&mut self) -> u32 {
        self.rng.borrow_mut().next_draw()
    }

    fn unported(&mut self, what: &'static str, address: u32) {
        if self.reported.insert(address) {
            println!("[unported] 0x{address:08X} {what}: he does without");
        }
    }

    fn drop_zones(&mut self) -> std::rc::Rc<RefCell<crate::ai::drop_zone::DropZoneQueue>> {
        self.drop_zones.clone()
    }

    fn ray(&mut self, from: Vec3, to: Vec3, layers: u32, ignore: u32) -> Option<Struck> {
        WayWorld::ray(self, from, to, layers, ignore)
    }

    /// `0x414E80` / `0x414DE0` for the pilot's probe `0x56C590`. Without an answer nothing is in the way (reported once).
    fn sweep_box(&mut self, size: Vec3, quat: Quat, from: Vec3, to: Vec3, layers: u32, ignore: &[u32]) -> Option<Struck> {
        let asker = if ignore.len() > 1 { 0x0041_4E80 } else { 0x0041_4DE0 };
        self.box_cast(size, quat, from, to, layers, ignore, false, asker).ok().flatten()
    }

    /// `0x5873E0`. STAND-IN: the port does not read the seat's ControllerWeapon records (`0x00DF7D88`), nor the weapon
    /// record's `+0x5C` axes, the least range and cone of its `0x585840` record, nor the turret's axes, nor
    /// `[agent+0x70D]` bit 4 (no source). Nothing is blocked: the call is logged once and the arc is not tested
    /// ([`crate::ai::mount::arc_holds`] is the arc itself).
    fn seat_arc_covers(&mut self, _own: u32, _target: &crate::ai::mind::Known, _scale: f32) -> bool {
        self.unported(
            "a mounted gun's arc of his seat: the ControllerWeapon records, the turret axes, the weapon record's facts and [agent+0x70D] bit 4 are not ported; nothing blocks",
            0x0058_73E0,
        );
        true
    }
}

/// `0x537160`: the seat of `vehicle` worth the most to `own` who stands at `from`, with the entrance that leads to it
/// (`0x536D10`); or, for one who is on his way, the seat and entrance he goes to, as they are now. The `AiUnUsable` row of a
/// seat (`0x53723B`) is not asked: `Vehicle.Usable` gives the vehicle one.
fn way_in(stream: &StreamingWorld, asks: &mut Asks, own: u32, from: Vec3, (vehicle, seats, chosen): (u32, i32, Option<(u32, u32)>)) -> Option<WayIn> {
    let (middle, turned) = stream.transform_of(vehicle)?;
    let middle = Vec3::from(middle);
    let open = |seat: u32| stream.rider_links().first_attached_under(seat).is_none_or(|r| r == 0 || r == own);
    let (seat, entrance) = match chosen {
        Some(c) => c,
        None => {
            let wide = asks.object(vehicle).map_or(VEHICLE_WIDE, |b| b.max.x - b.min.x);
            let mut best = (0.0, None);
            for seat in stream.seat_links().attached_under(vehicle) {
                let worth = stream.seat_flags(seat).map_or(0.0, |f| seat_worth(f.word, seats));
                if worth == 0.0 || stream.rider_links().first_attached_under(seat).is_some_and(|r| r != 0) || best.0 >= worth + 1.0 {
                    continue;
                }
                let mut near = (-1.0, None);
                for row in stream.entrance_to_seat(seat).iter().filter(|r| r.can_enter) {
                    let Some(entrance) = stream.entrance_links().rows().find(|&(owner, _, l)| owner == vehicle && l.name == row.name).map(|l| l.1) else { continue };
                    if stream.entrance_parameters(entrance).is_none_or(|p| p.flags & (FLAG_HIJACK_ONLY | FLAG_LADDER) != 0) {
                        continue;
                    }
                    let Some(at) = stream.transform_of(entrance).map(|t| Vec3::from(t.0)) else { continue };
                    let far = (at - from).length_squared();
                    let good = entrance_worth(far, (at - middle).with_y(0.0).length_squared(), (wide * 0.6).powi(2));
                    if good > near.0 {
                        near = (good, Some((entrance, far)));
                    }
                }
                let Some((entrance, far)) = near.1 else { continue };
                let good = worth + 1.0 / (far + 1.0);
                if good > best.0 {
                    best = (good, Some((seat, entrance)));
                }
            }
            best.1?
        }
    };
    let (at, quat) = stream.transform_of(entrance)?;
    let body = asks.game.car(vehicle).and_then(|c| c.bodies.first().copied());
    Some(WayIn {
        vehicle,
        seat,
        entrance,
        at: at.into(),
        facing: Quat::from_array(quat) * Vec3::Z,
        reach: stream.entrance_parameters(entrance).map_or(ENTRANCE_REACH, |p| p.use_distance),
        open: open(seat) && vehicle_upright(Some(turned)),
        speed: body.map_or(0.0, |b| {
            let v = asks.havok.motion(b).linear_velocity;
            Vec3::new(v[0], v[1], v[2]).length()
        }),
    })
}

/// One think of every agent. Answers their orders, by guid.
pub fn think(
    world: &World,
    guids: &RefCell<GuidMap>,
    stream: &mut StreamingWorld,
    ai: &mut crate::ai::AiWorld,
    solid: &dyn PhysicsQuery,
    dt: f32,
    shots: &[Shot],
    asks: &mut Asks,
) -> Vec<(u32, Vec<Command>)> {
    if ai.agent_list.is_empty() {
        return Vec::new();
    }
    if !shots.is_empty() {
        asks.unported("the record of a gun's noise, seen from 40 m and heard from 30 (type 0x13), and the look round that follows it,", 0x58_AD60);
    }
    let mut bodies: Vec<Body> = {
        let guids = guids.borrow();
        world
            .query::<(Entity, &HumanPhysicsActor, &Transform, &mercs2_core::Health)>()
            .iter()
            .filter_map(|(entity, actor, t, health)| {
                let guid = guids.key_of(entity)?;
                let facing = t.rotation * Vec3::Z;
                Some(Body {
                    guid,
                    entity,
                    pos: t.translation,
                    point: t.translation + Vec3::Y * AIM_HEIGHT,
                    rotation: t.rotation,
                    facing: Vec3::new(facing.x, 0.0, facing.z).normalize_or_zero(),
                    faction: stream.faction_of(guid),
                    sight: stream.stimulus(guid).unwrap_or(PLAIN_SIGHT),
                    dead: health.cur <= 0.0,
                    seated: actor.seated,
                    middle: (actor.capsules[0].vertex_a[1] + actor.capsules[0].vertex_b[1]) * 0.5,
                    velocity: Vec3::new(actor.proxy.velocity[0], actor.proxy.velocity[1], actor.proxy.velocity[2]),
                })
            })
            .collect()
    };
    for b in &mut bodies {
        match stream.instance_hardpoint(HardpointLookup::FindTransforms, b.guid, AIM_POINT) {
            Ok(Some(m)) => b.point = Vec3::new(m[12], m[13], m[14]),
            Ok(None) => {}
            Err(e) => {
                if asks.reported.insert(AIM_POINT) {
                    println!("[mind] the aim point of 0x{:08X} is taken {AIM_HEIGHT} m over the feet: {e}", b.guid);
                }
            }
        }
    }
    let stream: &StreamingWorld = stream;
    let place_of = |guid: u32| {
        let e = guids.borrow().entity_of(guid)?;
        world.get::<&Transform>(e).ok().map(|t| t.translation)
    };
    let steps = steps_a_frame(ai.agent_list.iter().filter(|h| ai.agent(**h).search.is_some()).count());
    let mut orders = Vec::new();
    // the cover manager (`0x4C98xx`, x360 `FUN_822CC020`) works on one request at a time, the first in the list here; the
    // exe keeps eight and takes a few frames for each
    if let Some(&handle) = ai.agent_list.iter().find(|h| ai.agent(**h).mind.cover_search().is_some()) {
        if let Some(request) = ai.agent(handle).mind.cover_search().cloned() {
            let around = asks.covering(stream, request.center, request.radius);
            let found = cover::find(&request, &around, asks);
            let guid = ai.agent(handle).guid;
            println!("[mind] 0x{guid:08X}: {} things to stand behind, {}", around.len(), found.map_or("no place".to_string(), |c| format!("at {:.2?} of 0x{:08X}", c.at.to_array(), c.object)));
            ai.agent_mut(handle).mind.cover_found(found);
        }
    }
    let shows: Vec<Shows> = bodies
        .iter()
        .map(|b| {
            let player = asks.players.get(&b.guid).copied();
            Shows {
                guid: b.guid,
                sight: b.sight,
                modifier: stream.stimulus_modifier(b.guid),
                gait: player.unwrap_or_else(|| crate::locomotion::gait_of(world, b.entity)),
                upright: world.get::<&mercs2_core::HumanState>(b.entity).map_or(true, |s| s.stance == crate::ai::place::stance::UPRIGHT),
                speed: b.velocity.length_squared(),
                player: player.is_some(),
                dead: b.dead,
                armed: world.get::<&RuntimeInventory>(b.entity).is_ok_and(|i| i.equipped_primary.is_some()),
            }
        })
        .collect();
    ai.stimuli.tick(&shows, dt, &mut || asks.rng.borrow_mut().next_unit());
    asks.claims = std::mem::take(&mut ai.claims);
    asks.claims.tick(dt);
    asks.throw_wait = ai.throw_wait - dt;
    asks.vehicles = bodies
        .iter()
        .filter(|b| b.seated)
        .filter_map(|b| Some((b.guid, stream.rider_links().owner_of(b.guid).and_then(|seat| stream.seat_links().owner_of(seat))?)))
        .collect();
    for handle in ai.agent_list.clone() {
        let guid = ai.agent(handle).guid;
        let Some(me) = bodies.iter().find(|b| b.guid == guid) else { continue };
        if me.dead {
            continue;
        }
        let ordered = ai.agent(handle).mind.goal().map_or(0, |g| g.target);
        let target = ai.agent(handle).mind.target();
        let due = ai.agent_mut(handle).looks.due(dt);
        let eyes = me.pos + Vec3::Y * EYES;
        // `outer + 0x7F8..+0x800` as `0x5709F0` set them at his making (his own `Perception`, or his RuntimePhysicalLink
        // owner's: a seated rider senses with his vehicle's)
        let [vision, hearing, view] = ai.agent(handle).perception.unwrap_or(PLAIN_EYES);
        let people: Vec<Person> = bodies
            .iter()
            .filter(|b| b.guid != guid)
            .map(|b| {
                let relation = ai.feeling((guid, me.faction), (b.guid, b.faction)) as f32;
                // only who is disliked or to be attacked is looked for: nothing in the port asks about the others yet
                let way = b.point - eyes;
                let shown = ai.stimuli.of(b.guid).copied();
                let [seen, heard] = shown.map_or(b.sight, |s| [s.seen, s.heard]);
                let near = way.length_squared() < (seen * vision * 1.5).powi(2);
                // his target he looks at in every think, the others by their list
                let looked_at = target == Some(b.guid) || ordered == b.guid || shown.is_none_or(|s| due[s.list]);
                let matters = looked_at && (relation < 0.0 || ordered == b.guid);
                let in_view = matters && near && !b.dead && solid.raycast(eyes, way.normalize_or_zero(), way.length()).is_none();
                // INFERRED: a player looks where his body does; the exe takes his own record of it (`0x55921D`)
                let upright = world.get::<&mercs2_core::HumanState>(b.entity).map_or(true, |s| s.stance == crate::ai::place::stance::UPRIGHT);
                // `0x58AF00`: his record's velocity (`+0x28`) is that of his physics actor (`0x432740`, slot `+0x4C`), for a
                // person the player or not `0x4244A0`, the character proxy's, or his ragdoll's while that is up (his proxy
                // keeps what it had when he was knocked down); one that is not finite is taken as zero (`0x822D40`)
                let velocity = asks.game.ragdolls.velocity(asks.havok, b.guid).map_or(b.velocity, Vec3::from_array);
                let velocity = if velocity.is_finite() { velocity } else { Vec3::ZERO };
                Person { guid: b.guid, pos: b.point, velocity, facing: b.facing, upright, relation, visibility: seen, audibility: heard, looked_at, in_view, dead: b.dead }
            })
            .collect();
        let behavior = ai.behavior(handle, stream.ai_behavior(guid).unwrap_or_default());
        let speeds = stream.ai_speeds(guid).unwrap_or(PLAIN_SPEEDS);
        let way = ai.agent(handle).mind.way_wanted().and_then(|w| way_in(stream, asks, guid, me.pos, w));
        let sits = crate::riding::seat_controller(stream, guid).unwrap_or_else(|e| {
            if asks.reported.insert(0x58_8B20) {
                println!("[mind] 0x588B20: {e}; taken as on foot");
            }
            None
        });
        // RECORDED (`ai/soldier_seat_side`, the Callback of "Enter" comes when he has sat down): while he climbs in he does
        // not belong to the vehicle yet
        let climbs = stream.rider_link_state(guid).is_some_and(|(_, w)| ENTERS.contains(&w[1]));
        let seated = sits.filter(|_| !climbs);
        let agent = ai.agent_mut(handle);
        agent.sits(seated.map_or(0, |s| s.0), seated.map_or(KIND_ON_FOOT, |s| s.1.kind()));
        // A gunner's weapon is the seat's gun (`TurretAttack`, `0x5511C0`), which `join_soldier_guns` puts in his
        // RuntimeInventory `equipped_vehicle` while he sits in it; his rifle is not his weapon there.
        // `0x587CBE`: asked about his own position
        let unseen = !crate::ai::fight::seen_by_a_viewer(&asks.viewers, me.pos);
        let weapon = if seated.is_some_and(|s| seat_has_gun(s.1.kind())) {
            gun_of(world, guids, stream, me.entity, unseen)
        } else {
            weapon_of(world, guids, stream, me.entity, unseen)
        };
        let (posture, action) = world.get::<&mercs2_core::HumanState>(me.entity).map(|s| (s.stance, s.action)).unwrap_or((0, 0));
        let heli = (agent.kind() == crate::ai::heli::PILOT_KIND).then(|| heli_facts(world, guids, asks, agent.vehicle)).flatten();
        let own = Own {
            guid,
            pos: me.pos,
            eyes,
            facing: me.facing,
            vision,
            hearing,
            view_cos: (view * 0.5).to_radians().cos(),
            start: StartFacts {
                kind: agent.kind(),
                stance: i8::from(posture == crate::combat::reload::STANCE_CROUCHED),
                in_vehicle: agent.vehicle != 0,
                weapon_ready: weapon.is_some(),
                speed: me.velocity.length(),
                // `outer + 0x1365` is `inner + 0x70D`: the agent's update clears its bit 0 every frame (`0x555807`)
                // and the pilot's record update sets it (`0x556512`) before the plan is made
                airborne: heli.as_ref().is_some_and(|h| h.airborne),
                ..StartFacts::default()
            },
            seat_link: sits.is_some(),
            vehicle: agent.vehicle,
            way,
            weapon,
            thrown: thrown_of(world, guids, stream, me.entity, guid),
            action,
            stance: posture,
            middle: me.pos + Vec3::Y * me.middle,
            // `0x5552FD`..`0x555345` on his box (the box `0x554E70` keeps, [`PERSON_MIN`]..[`PERSON_MAX`] on foot)
            radius: (PERSON_MAX.x - PERSON_MIN.x).max(PERSON_MAX.z - PERSON_MIN.z) * 0.5,
            behavior,
            moving: me.velocity.length_squared() > MOVES,
            speeds,
            goal_at: agent.mind.goal().and_then(|g| g.at.or_else(|| place_of(g.target))),
            arrived: false,
            on_way: false,
            off_way: 0.0,
            anchor: (agent.anchor.dist >= 0.0 && agent.anchor.flags & ANCHOR_LOCK_LIFT == 0)
                .then_some(Anchor { pos: agent.anchor.pos, dist: agent.anchor.dist }),
            bound_to: agent.anchor.pos,
            heli,
        };
        (agent.body.pos, agent.body.quat, agent.body.velocity) = (me.pos, me.rotation.to_array(), me.velocity);
        (agent.body.box_min, agent.body.box_max) = (PERSON_MIN, PERSON_MAX);
        let rng = asks.rng;
        if agent.follow_way(dt, steps, &mut rng.borrow_mut(), asks) {
            asks.unported("the way around what came to stand in his way", 0x55_85D9);
        }
        let more = agent.route.first().is_some_and(|i| agent.route.node(i).next.is_some());
        let own = Own {
            arrived: agent.arrived(),
            on_way: agent.follower.flags & FOLLOW_FOLLOWED != 0,
            off_way: if more { agent.follower.reject_time } else { 0.0 },
            ..own
        };
        for shot in shots {
            agent.mind.shot(&own, &people, shot, asks);
        }
        let mut commands = agent.mind.think(&own, &people, dt, asks);
        let path = |key: u32| {
            let row = guids.borrow().scene(key).copied()?;
            Some((stream.path_of(key)?.points.as_slice(), EntityTransform { pos: row.pos.into(), quat: row.quat }))
        };
        walk(agent, own.start.stance != 0, &path, &mut commands);
        let doing = agent.mind.action().map_or("nothing", |a| a.name);
        if agent.doing != doing {
            println!("[mind] 0x{guid:08X}: {} -> {doing}, against 0x{:08X}", agent.doing, agent.mind.target().unwrap_or(0));
            agent.doing = doing;
        }
        if !commands.is_empty() {
            orders.push((guid, commands));
        }
    }
    ai.claims = std::mem::take(&mut asks.claims);
    ai.throw_wait = asks.throw_wait;
    orders
}

/// What the pilot of `vehicle` reads of it ([`crate::ai::heli::HeliFacts`]); `None` when it is no helicopter in the Havok
/// world. A pilot's place and turn (`inner + 0x280`, `+0x290`) are the helicopter's, not his seat's: the agent's update
/// asks `0x665AF0` for the key of his vehicle (`0x55507B`..`0x555098`: seated, of a kind other than 0, 6 and 7) and
/// stores what it answers (`0x55518C`..`0x5551DB`). His box is the helicopter's (`0x433EB0` at `0x55527F`,
/// [`WayWorld::object`]) and his radius half its larger flat side (`0x5552FD`).
fn heli_facts(world: &World, guids: &RefCell<GuidMap>, asks: &mut Asks, vehicle: u32) -> Option<crate::ai::heli::HeliFacts> {
    let h = asks.game.heli(vehicle)?;
    let records = *h.records();
    // `0x5564F2`..`0x55651E`: in the air unless the owner's actor (`+0x140`) has been on the ground over 0.5 s
    let airborne = !h.actor.as_ref().is_some_and(|a| a.ground_time > 0.5);
    let b = WayWorld::object(asks, vehicle)?;
    let radius = (b.max.x - b.min.x).max(b.max.z - b.min.z) * 0.5;
    let e = guids.borrow().entity_of(vehicle)?;
    let (pos, rotation) = world.get::<&Transform>(e).ok().map(|t| (t.translation, t.rotation))?;
    let velocity = world.get::<&crate::havok::BodyVelocity>(e).map_or(Vec3::ZERO, |v| v.0);
    // `0x5851B0`: the ground under him, from 1000 m above to 1000 m below (`0xDFDDC8`, `0xBEAAF4`)
    let ground = WayWorld::ray(asks, Vec3::new(pos.x, 1000.0, pos.z), Vec3::new(pos.x, -1000.0, pos.z), crate::ai::heli::RAY_LAYERS, vehicle).map(|s| s.point.y);
    // `0x566990` -> `0x481710`: the water's height at his place, through the AI's water query (a STAND-IN with no water)
    let water = WayWorld::water(asks, pos);
    if water.is_none() {
        MindWorld::unported(asks, "0x566990 -> 0x481710: the water under a pilot (the AI's water query answers none)", 0x56_6990);
    }
    Some(crate::ai::heli::HeliFacts {
        vehicle,
        pos,
        rotation,
        velocity,
        box_min: b.min,
        box_max: b.max,
        radius,
        airborne,
        ground,
        water,
        flight: records.ai.map(|a| [a.max_elevation_speed, a.max_fwd_speed, a.max_right_speed]),
        tuning: records.tuning,
        winch: asks.game.winch_facts(asks.havok, vehicle),
    })
}

/// `f32 [0xB92B58]` and `[0xCDB0FC]`: the drop-zone probe's cylinder, 0.1 tall from its foot, with the convex radius
/// 0.05 (`0x5675F0`, `0x415030`).
const PROBE_HEIGHT: f32 = 0.1;
const PROBE_PADDING: f32 = 0.05;

/// What the drop-zone search asks of the world ([`crate::ai::drop_zone::DropZoneWorld`]): the Havok world and its game
/// side, the still water, and the streaming world's `Label` rows and RuntimePhysicalLink relation, each borrowed only for
/// its question (a callback runs between the steps, [`crate::ai::drop_zone::run`]).
pub struct DropZoneAsks<'a> {
    pub havok: &'a HavokWorld,
    pub game: &'a HavokGame,
    pub water: &'a crate::water_sim::WaterWorld,
    pub stream: &'a RefCell<StreamingWorld>,
    pub links: &'a RefCell<mercs2_core::RuntimePhysicalLinks>,
    pub guids: &'a std::rc::Rc<RefCell<GuidMap>>,
}

impl DropZoneAsks<'_> {
    fn ray_height(&self, from: [f32; 3], to: [f32; 3], ignore: &[u32]) -> Result<Option<f32>, String> {
        let ray = WorldRay { from: Vec3::from(from), to: Vec3::from(to), layer_mask: crate::ai::drop_zone::LAYERS, ignore, any_hit: false };
        Ok((WorldRays { world: self.havok, game: self.game }).cast_ray(&ray)?.map(|h| h.point.y))
    }
}

impl crate::ai::drop_zone::DropZoneWorld for DropZoneAsks<'_> {
    /// `0x4157C0` with the collector `0x416C90` holds.
    fn ray(&mut self, from: [f32; 3], to: [f32; 3], ignore: &[u32]) -> Result<Option<f32>, String> {
        self.ray_height(from, to, ignore)
    }

    /// `0x414AA0` (SecuROM body `0x0248D680`): one collector `0x416F10` per ray (`0x1A0` apart), each ray's input clipped as
    /// `0x4157C0`'s (`0x414850`: the broadphase's extents drawn in by 1.0, `0x414090`) and cast by `0x6B29B0`, each hit's
    /// record by `0x414530` (`0x4146F0`). INFERRED: each ray answers as `0x4157C0` would; `0x6B29B0`'s group cast is not
    /// read.
    fn rays(&mut self, rays: &[([f32; 3], [f32; 3]); 3], ignore: &[u32]) -> Result<[Option<f32>; 3], String> {
        let mut out = [None; 3];
        for (o, (from, to)) in out.iter_mut().zip(rays) {
            *o = self.ray_height(*from, *to, ignore)?;
        }
        Ok(out)
    }

    /// `0x481710` on the level's watermap.
    fn water(&mut self, x: f32, z: f32) -> Option<f32> {
        self.water.waterline().static_height(x, z)
    }

    /// `0x5675E0` → `0x415020` → `0x414CD0`: the cylinder from (0, 0, 0) to (0, 0.1, 0) of `radius`, from `bottom`
    /// straight down by `drop`, unturned, mask [`crate::ai::drop_zone::LAYERS`], any hit (`0x4150AC`).
    fn probe(&mut self, bottom: [f32; 3], radius: f32, drop: f32, ignore: &[u32]) -> Result<bool, String> {
        let at = Vec3::from(bottom);
        let cast = WorldShapeCast {
            shape: CastShape::Cylinder { a: Vec3::ZERO, b: Vec3::new(0.0, PROBE_HEIGHT, 0.0), cylinder_radius: radius, radius: PROBE_PADDING },
            position: at,
            rotation: [0.0, 0.0, 0.0, 1.0],
            end: Vec3::new(at.x, at.y - drop, at.z),
            layer_mask: crate::ai::drop_zone::LAYERS,
            ignore,
            any_hit: true,
        };
        Ok((WorldShapeCasts { world: self.havok, links: &self.game.links }).shape_cast(&cast)?.is_some())
    }

    /// `0x404160`: the owners of the links of every handle whose broadphase box meets the box, in the query's order, each
    /// once (as `BlastHost::in_box`).
    fn objects_in_box(&mut self, lo: [f32; 3], hi: [f32; 3]) -> Result<Vec<(u32, i32)>, String> {
        let mut met: Vec<(u32, i32)> = Vec::new();
        for h in self.havok.in_aabb(lo, hi)? {
            let Some(l) = self.game.links.get_handle(h) else { continue };
            if !met.iter().any(|m| m.0 == l.owner.guid) {
                met.push((l.owner.guid, l.owner.type_id));
            }
        }
        Ok(met)
    }

    fn has_label(&mut self, guid: u32, label: u32) -> Result<bool, String> {
        let stream = self.stream.try_borrow().map_err(|_| format!("0x5674AA: the Label rows of 0x{guid:08X} are asked while the streaming world is borrowed"))?;
        Ok(stream.has_label(guid, label))
    }

    /// `0x24723A0`: each object attached under `guid` in RuntimePhysicalLink `0xDF9110` that holds a PhysicsActor row
    /// (`0x432740`), as the projectiles' expander `0x62E540` keeps them.
    fn linked(&mut self, guid: u32) -> Result<Vec<u32>, String> {
        let rows = crate::runtime::AwakeActorRows(self.guids.clone());
        let links = self.links.try_borrow().map_err(|_| format!("0x24723A0: the RuntimePhysicalLink rows under 0x{guid:08X} are asked while the relation is borrowed"))?;
        let mut out = Vec::new();
        for child in links.attached_under(guid) {
            if child != 0 && crate::combat::PhysicsActorRows::holds_actor(&rows, child)? {
                out.push(child);
            }
        }
        Ok(out)
    }
}

/// The pilots' posts for the helicopter ring (`0x538C00`), in order.
pub fn heli_posts(orders: &[(u32, Vec<Command>)]) -> Vec<crate::vehicle::CommandRecord> {
    orders
        .iter()
        .flat_map(|(_, c)| c.iter().filter_map(|c| if let Command::Heli { vehicle, control, value } = *c { Some(crate::vehicle::CommandRecord::new(vehicle, control, value)) } else { None }))
        .collect()
}

/// A walk the mind ordered becomes the step of it: along the way that was found, and straight until there is one
/// (`0x544340`). The same along a path, whose points and place `path` knows.
fn walk<'a>(agent: &mut Agent, kneels: bool, path: &dyn Fn(u32) -> Option<(&'a [[f32; 3]], EntityTransform)>, commands: &mut Vec<Command>) {
    let mut step = None;
    for (i, c) in commands.iter().enumerate() {
        match *c {
            Command::Walk { to, speed } => {
                agent.set_destination(to);
                step = Some((i, speed));
            }
            Command::Follow { speed } => step = Some((i, speed)),
            Command::Lay { path: key, start, reverse, on } => {
                let laid = path(key).ok_or_else(|| "no path any more".to_string()).and_then(|(points, at)| agent.lay_path(points, &at, start, reverse, on));
                if let Err(e) = laid {
                    println!("[mind] 0x55AB50: 0x{:08X} along 0x{key:08X}: {e}", agent.guid);
                }
            }
            Command::Leave => agent.leave_way(),
            _ => {}
        }
    }
    let Some((i, speed)) = step else { return };
    match agent.walk(speed, u32::from(kneels)) {
        Ok(step) => {
            commands[i] = Command::Move(step.velocity);
            if step.rises {
                commands.push(Command::Act(event::STAND));
            }
        }
        Err(e) => {
            commands[i] = Command::Move(Vec3::ZERO);
            println!("[mind] 0x56A110: 0x{:08X}: {e}", agent.guid);
        }
    }
}

/// The primary weapon in someone's hands, with the AI's hint for it; none without a hint (the AI does not use it).
fn weapon_of(world: &World, guids: &RefCell<GuidMap>, stream: &StreamingWorld, owner: Entity, unseen: bool) -> Option<WeaponFacts> {
    let weapon = world.get::<&RuntimeInventory>(owner).ok()?.equipped_primary?;
    weapon_facts(world, guids, stream, weapon, unseen)
}

/// The seat's gun of a gunner (`equipped_vehicle`, the slot `seated_gun_step` fills for the hero), with its hint.
fn gun_of(world: &World, guids: &RefCell<GuidMap>, stream: &StreamingWorld, owner: Entity, unseen: bool) -> Option<WeaponFacts> {
    let gun = world.get::<&RuntimeInventory>(owner).ok()?.equipped_vehicle?;
    weapon_facts(world, guids, stream, gun, unseen)
}

fn weapon_facts(world: &World, guids: &RefCell<GuidMap>, stream: &StreamingWorld, weapon: Entity, unseen: bool) -> Option<WeaponFacts> {
    let (held, clip) = world.get::<&RuntimeWeapon>(weapon).map(|r| (r.flags & 0x10 != 0, r.clip)).ok()?;
    let guid = guids.borrow().key_of(weapon)?;
    let low = stream.clip_size(guid).is_some_and(|full| f32::from(clip) < f32::from(full) * LOW_MAGAZINE);
    Some(WeaponFacts { guid, hint: stream.weapon_hint(guid)?, held, empty: clip == 0, low, unseen })
}

/// The thrown weapon in the person's other slot, and what `0x51E190` says about it. Its count does not matter to one with
/// CheatInfiniteAmmo, which everyone the AI drives has (`0x66B771`).
fn thrown_of(world: &World, guids: &RefCell<GuidMap>, stream: &StreamingWorld, owner: Entity, guid: u32) -> Option<ThrownFacts> {
    let (weapon, in_use) = world.get::<&RuntimeInventory>(owner).map(|i| (i.equipped_secondary, i.weapon_in_use)).ok()?;
    let weapon = weapon?;
    let (kind, held, left) = world.get::<&RuntimeWeapon>(weapon).map(|r| (r.flags & 3, r.flags & 0x10 != 0, r.reserve)).ok()?;
    if kind != 1 {
        return None;
    }
    let key = guids.borrow().key_of(weapon)?;
    let endless = world.get::<&crate::combat::CheatInfiniteAmmo>(owner).is_ok() || stream.weapon_thrown_infinite(key).unwrap_or(false);
    Some(ThrownFacts { weapon: key, held, free: (endless || left > 0) && in_use.is_none(), in_hand: stream.holding(guid).is_some() })
}

/// What the orders do to the bodies: kinds 1 to 3 of `0x426D90`.
pub fn order_bodies(world: &mut World, guids: &RefCell<GuidMap>, orders: &[(u32, Vec<Command>)]) -> Result<(), String> {
    for (guid, commands) in orders {
        let Some(e) = guids.borrow().entity_of(*guid) else { continue };
        let mut body = world.get::<&BodyOrders>(e).map(|b| b.0).unwrap_or_default();
        for c in commands {
            match *c {
                Command::Move(to) => body.move_dir = to,
                Command::Look(to) => body.aim = to,
                Command::Hold(mode) => body.stance = Some(if mode == 2 { Stance::Aim } else { Stance::Neutral }),
                _ => {}
            }
        }
        world.insert_one(e, BodyOrders(LocomotionInput { ..body })).map_err(|err| format!("the mind's orders for 0x{guid:08X}: {err}"))?;
    }
    Ok(())
}

/// The AI message ring's records the orders post (`0x423D10`): the events for the HumanStateMachines, as the player's own
/// posts, and the melee requests (`0x56A920`) for the melee object.
pub fn state_posts(orders: &[(u32, Vec<Command>)]) -> Vec<[u32; 3]> {
    orders
        .iter()
        .flat_map(|(guid, c)| {
            c.iter().filter_map(|c| match *c {
                Command::Act(event) => Some([*guid, event, 0]),
                Command::Melee { target } => Some([*guid, crate::melee::EVENT_MELEE, target]),
                _ => None,
            })
        })
        .collect()
}

/// The link events (`0x4239F0`) the orders post: the use of an entrance (kind 0, the player's Use) and the way out (kind 4,
/// whose reader finds the exit entrance itself).
pub fn link_posts(orders: &[(u32, Vec<Command>)]) -> Vec<LinkEvent> {
    let event = |guid: u32, c: &Command| match *c {
        Command::Enter { entrance, seat } => Some(LinkEvent { kind: 0, object: guid, target: entrance, seat, ..Default::default() }),
        Command::GetOut => Some(LinkEvent { kind: 4, object: guid, ..Default::default() }),
        _ => None,
    };
    orders.iter().flat_map(|(guid, c)| c.iter().filter_map(move |c| event(*guid, c))).collect()
}

/// The orders that are over since the last call: whose, which (its handle), and whether he did what it said (`0x567DB0`).
pub fn orders_over(ai: &mut crate::ai::AiWorld) -> Vec<(u32, u32, bool)> {
    let mut over = Vec::new();
    for handle in ai.agent_list.clone() {
        let agent = ai.agent_mut(handle);
        over.extend(agent.mind.take_over().into_iter().map(|(order, done)| (agent.guid, order, done)));
    }
    over
}

/// The end of the weapon owner's reader of a state transition (`0x51C85A`, `0x51D9D0`): when `guid`'s new action is one
/// nobody fires in (its state record's `+0x1E` is 0), a reload is over and the trigger of the weapon in use goes up.
pub fn action_began(world: &World, weapons: &mut dyn crate::onfoot::MapperWeapons, entity: Entity, guid: u32) -> Result<(), String> {
    let fires = match world.get::<&crate::player::state_table::HsmRecords>(entity) {
        Ok(h) => h.current_action().map(|a| a.byte(0x1E)).transpose()?.is_some_and(|b| b != 0),
        Err(_) => return Ok(()),
    };
    let in_use = weapons.inventory(guid)?.map_or(0, |i| i.in_use);
    if !fires && in_use != 0 {
        crate::onfoot::on_records(weapons, in_use, |r, h| {
            r.weapon.state &= !3;
            firing::trigger_release(r, in_use, firing::RELEASE_AIM, false, h)
        })?;
    }
    Ok(())
}

/// What the orders do to the weapons, through the fire path the player's mapper calls. Answers what a reload hands on.
pub fn order_weapons(world: &World, guids: &RefCell<GuidMap>, weapons: &mut dyn crate::onfoot::MapperWeapons, orders: &[(u32, Vec<Command>)]) -> Result<ReloadPorts, String> {
    let mut ports = ReloadPorts::default();
    for (guid, c) in orders.iter().flat_map(|(guid, c)| c.iter().map(move |c| (*guid, c))) {
        match *c {
            // `0x56DB50` for someone on foot: the release, then the reload of what he has in his hands
            Command::Reload { weapon } => {
                let owner = guids.borrow().entity_of(guid);
                // `0x51DB20`: without an RTHuman record he does not run
                ports.owner_running = owner.is_some_and(|e| {
                    let stance = world.get::<&mercs2_core::HumanState>(e).map_or(0, |s| s.stance);
                    world.get::<&mercs2_core::RtHuman>(e).is_ok_and(|r| reload::owner_runs((r.flags_3c >> 2) as u8 & 7, stance))
                });
                crate::onfoot::on_records(weapons, weapon, |r, h| firing::trigger_release(r, weapon, firing::RELEASE_AIM, false, h))?;
                crate::onfoot::on_records(weapons, weapon, |r, h| reload::reload(weapon, false, r, h, &mut ports))?;
            }
            Command::AimAt { weapon, point } => {
                crate::onfoot::on_records(weapons, weapon, |r, _| Ok(firing::set_aim_target(weapon, Some(r.weapon), point.to_array())))?;
            }
            Command::Press { weapon } => {
                crate::onfoot::on_records(weapons, weapon, |r, h| firing::trigger_press(r, weapon, false, h))?;
            }
            Command::Grab { weapon } => {
                if crate::onfoot::on_records(weapons, weapon, |r, h| firing::trigger_press(r, weapon, true, h))? == Some(true) {
                    ports.posts.push([guid, crate::ai::place::event::AI_GRAB_GRENADE, 0]);
                }
            }
            Command::Throw { weapon, dir, speed } => {
                crate::onfoot::on_records(weapons, weapon, |r, h| {
                    (r.weapon.aim_target, r.weapon.aim_dir) = ([0.0; 3], dir.to_array());
                    firing::trigger_release(r, weapon, speed, true, h)
                })?;
            }
            Command::Release { weapon } => {
                crate::onfoot::on_records(weapons, weapon, |r, h| firing::trigger_release(r, weapon, firing::RELEASE_AIM, true, h))?;
            }
            _ => {}
        }
    }
    Ok(ports)
}
