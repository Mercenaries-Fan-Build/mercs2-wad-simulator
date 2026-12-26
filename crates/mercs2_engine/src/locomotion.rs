//! `SceneLocomotion` — the engine's composition of the streamed world behind
//! [`mercs2_core::LocomotionQuery`].
//!
//! On-foot movement needs three different world sources: the collision world for walls, the terrain
//! heightfield for outdoor ground, and the watermap for the swim FSM. Those live in three crates that
//! must not know about each other, so the character controller in `mercs2_player` takes the
//! `LocomotionQuery` *contract* and this type supplies it.
//!
//! **Why the adapter lives here.** `mercs2_engine` is the one crate that already depends on all three
//! (`mercs2_physics`, `mercs2_water`, and its own `worldutil::HeightMap`). Putting the composition in
//! `mercs2_physics` instead would drag a `mercs2_water` edge into it — a leaf→leaf dependency the carve
//! rule forbids (`reimplementation_parallelization_plan.md` §4).
//!
//! It **borrows** rather than owns, so constructing one per frame costs nothing.

use mercs2_core::glam::Vec3;
use mercs2_core::locomotion_query::{LocomotionQuery, WaterColumn};
use mercs2_core::physics_query::{ClosestPoint, PhysicsQuery, RayHit};

use crate::worldutil::HeightMap;

/// Where a human is when its physics actor is made or changes seat: on foot, or in a seat whose
/// template's `SeatParameters` flags are the `Option` (`None` for a seat template without the
/// record).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Riding {
    OnFoot,
    Seated(Option<mercs2_formats::seat_link::SeatFlags>),
}

/// `HumanPhysics::Activate` (`FUN_004255C0`) and the human actor's creation `FUN_0066A2C0` for the
/// human entity `entity`, whose GUID is `guid` and whose template's `_HumanPhysics` record is
/// `physics`, standing at `position` (its feet): the actor
/// ([`mercs2_physics::hkp::character::HumanPhysicsActor::activate`], its two system groups drawn from
/// the Havok manager's counter), its link and its physics ([`crate::havok::HavokGame::insert_human`]),
/// and the actor as the entity's component. The physics goes on unless the human rides a seat
/// (`0x66A343`..`0x66A390`: its RiderLink record) whose `SeatParameters` record lacks
/// `bIsRiderVulnerable`; a seat template without the record leaves it on (`0x66A381`). A rider's
/// actor is seated (`+0x224` = 1 at `0x66A3A8`). The same for every human, hero or NPC. An entity
/// that has an actor already, or that is not in `ecs`, is an error.
pub fn activate_human(
    ecs: &mut mercs2_core::World,
    game: &mut crate::havok::HavokGame,
    world: &mut mercs2_physics::hkp::HavokWorld,
    entity: mercs2_core::Entity,
    guid: u32,
    physics: &mercs2_formats::human_physics::HumanPhysics,
    position: Vec3,
    riding: Riding,
) -> Result<(), String> {
    use mercs2_physics::hkp::character::HumanPhysicsActor;
    if !ecs.contains(entity) {
        return Err(format!("human 0x{guid:08X}: its entity is not in the world"));
    }
    if ecs.get::<&HumanPhysicsActor>(entity).is_ok() {
        return Err(format!("human 0x{guid:08X} is activated twice"));
    }
    let mut actor = HumanPhysicsActor::activate(world, physics, position, &mut game.system_groups().borrow_mut());
    let physics_on = match riding {
        Riding::OnFoot | Riding::Seated(None) => true,
        Riding::Seated(Some(seat)) => seat.rider_vulnerable,
    };
    game.insert_human(world, guid, &actor, physics_on)?;
    actor.seated = matches!(riding, Riding::Seated(_));
    ecs.insert_one(entity, actor).map_err(|e| format!("human 0x{guid:08X}: {e}"))
}

/// The Ai listener's complete `FUN_0066B710` (listener idx21, vtable `0xBCCBC8`, minted at `0x66FBE6`
/// from `m2("Ai")`) for the entity `entity` of GUID `guid`. In the exe's listener order it runs after
/// the `_HumanPhysics` complete (idx16, [`activate_human`]). The caller passes two things:
///
/// - `ai_record`: the entity's Ai record word 0, read own-else-template (container `0x17BD1C8`,
///   `FUN_005857E0`), or `None` when there is no record.
/// - `dead`: the SceneObject record's (`0x17C02D8`) byte `+0x1A` bit 0, the dead latch; `false` when
///   there is no record.
///
/// In the exe's order (raw listing `0x66B710`–`0x66B84A`):
///
/// 1. No record, or word 0 ≤ 0, does nothing (`0x66B727`–`0x66B730`). A dead latch does nothing
///    either (`0x66B746`).
/// 2. `0x58F090(guid)` (`0x66B758`). It is VM; the x360 twin `FUN_822F8998` requests the full agent in
///    the AI manager's per-GUID state record
///    ([`AiWorld::request_full_agent`](crate::ai::AiWorld::request_full_agent)); a ready request builds
///    the agent there from `agents` ([`AgentWorld`]).
/// 3. The CheatInfiniteAmmo add `0x649180(0xDF9B10, guid, 0, 0, &1)` (`0x66B771`): the
///    [`CheatInfiniteAmmo`](crate::combat::CheatInfiniteAmmo) marker on the entity. It has no cheat gate.
/// 4. The group `u16 [[0x1175E54] + 0x11408]` (`0x66B776`–`0x66B77C`), the AI manager's
///    [`AiWorld::physics_group`](crate::ai::AiWorld::physics_group). For an entity with a
///    PhysicsActor of kind 1 (a [`HumanPhysicsActor`](mercs2_physics::hkp::character::HumanPhysicsActor)),
///    the walk of its one link's keys calls setLayerAndGroup with layer −1 and that group
///    ([`crate::havok::HavokGame::set_human_layer_and_group`], `0x66B80C`–`0x66B81F`). An entity with
///    no actor stops here (`0x66B791`).
pub fn ai_listener_complete(
    ecs: &mut mercs2_core::World,
    game: &mut crate::havok::HavokGame,
    world: &mut mercs2_physics::hkp::HavokWorld,
    ai: &mut crate::ai::AiWorld,
    entity: mercs2_core::Entity,
    guid: u32,
    ai_record: Option<i32>,
    dead: bool,
    seat: Option<SeatedIn>,
    agents: &mut AgentWorld,
) -> Result<(), String> {
    if !ai_record.is_some_and(|w| w > 0) || dead {
        return Ok(());
    }
    let readiness = ai_agent_readiness(ecs, game, Some(entity), guid, seat);
    {
        let snapshot: &mercs2_core::World = ecs;
        let inputs = |g: u32| (agents.inputs_of)(snapshot, g);
        ai.request_full_agent(guid, readiness, &mut crate::ai::AgentBuild { rng: &mut *agents.rng, inputs: &inputs })?;
    }
    ecs.insert_one(entity, crate::combat::CheatInfiniteAmmo)
        .map_err(|e| format!("0x66B771: CheatInfiniteAmmo add for 0x{guid:08X}: {e}"))?;
    ai_listener_physics_groups(ecs, game, world, ai, entity)
}

/// What a transition to the full agent builds it from ([`crate::ai::AgentBuild`]): the game's random
/// state (`GameScriptHost::game_rng`) and the world's answers for a GUID, read from the ECS world as it
/// stands when the transition runs; and, for the HumanAnimationSystem complete, the soldier node's builder
/// ([`crate::spawn::SoldierBuilder`]: the streaming world's pool, lookup cache and reads, borrowed when it runs) and the
/// `(Stance, Action)` it creates a human's HumanStateMachine in when the human has none (`hsm_of`, read when the complete
/// runs: [`crate::game_world::StreamingWorld::hsm_creation`]). A drain without the builder refuses an Upright soldier's
/// complete; one without `hsm_of` refuses any HumanAnimationSystem complete.
pub struct AgentWorld<'a> {
    pub rng: &'a mut mercs2_core::random::Lcg,
    pub inputs_of: &'a dyn Fn(&mercs2_core::World, u32) -> Result<crate::ai::AgentInputs, String>,
    pub soldier: Option<&'a mut crate::spawn::SoldierBuilder<'a>>,
    pub hsm_of: Option<&'a HsmCreationRead<'a>>,
    /// EquipmentLink's complete with its walk run over the loadout host ([`crate::combat::inventory::equipment_link_complete_with`]).
    /// A drain without it runs the complete with the walk only logged ([`crate::combat::inventory::equipment_link_complete`]).
    pub equipment: Option<&'a mut EquipmentComplete<'a>>,
}

/// The EquipmentLink complete over a loadout host ([`AgentWorld::equipment`]).
pub type EquipmentComplete<'a> = dyn FnMut(&mut mercs2_core::World, mercs2_core::Entity) -> Result<(), String> + 'a;

/// The read of the `(Stance, Action)` idx42 creates a human's HumanStateMachine in ([`AgentWorld::hsm_of`]).
pub type HsmCreationRead<'a> = dyn Fn(u32) -> Result<(u32, u32), String> + 'a;

/// The world's answers for the agent constructor of `guid` ([`crate::ai::AgentInputs`]): the transform
/// `FUN_823F8370` reads (the entity's `Transform`; for a key whose entity has none, a human whose complete the
/// drain runs before its visual is built, GetTransform `FUN_00665AF0`'s answer, its RuntimeSceneObject record else
/// its SceneObject row, [`crate::link_tree::LinkFrame::get_transform`]; `None` with neither), its
/// `Anchor` record ([`crate::game_world::StreamingWorld::anchor_record`]) and, for a rider, its seat
/// ([`crate::riding::seat_controller`]) with the vehicle's record and transform; its `Perception` record and its
/// RuntimePhysicalLink owner's (`0x5709F0`: [`crate::game_world::StreamingWorld::physical_link_owner`]).
pub fn agent_inputs(
    ecs: &mercs2_core::World,
    guids: &mercs2_core::GuidMap,
    stream: &crate::game_world::StreamingWorld,
    guid: u32,
) -> Result<crate::ai::AgentInputs, String> {
    let transform_of = |g: u32| {
        if let Some(t) = guids.entity_of(g).and_then(|e| ecs.get::<&mercs2_core::Transform>(e).ok().map(|t| *t)) {
            return Some(crate::ai::nav::EntityTransform { pos: t.translation, quat: [t.rotation.x, t.rotation.y, t.rotation.z, t.rotation.w] });
        }
        let row = guids.scene(g).map(|r| r.pos).zip(guids.scene_rotation(g));
        let f = crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(g), row)?;
        Some(crate::ai::nav::EntityTransform { pos: Vec3::from(f.pos), quat: f.quat })
    };
    let seat = crate::riding::seat_controller(stream, guid)?.map(|(vehicle, controller)| crate::ai::RiderSeat {
        vehicle,
        controller,
        vehicle_anchor: stream.anchor_record(vehicle),
        vehicle_transform: transform_of(vehicle),
    });
    let carrier = stream.physical_link_owner(guid);
    Ok(crate::ai::AgentInputs {
        transform: transform_of(guid),
        anchor: stream.anchor_record(guid),
        seat,
        perception: stream.perception(guid),
        carrier,
        carrier_perception: if carrier != 0 { stream.perception(carrier) } else { None },
    })
}

/// The hash of the label `FUN_822FACE8` looks for on a rider: `pandemic_hash_m2("Vehicle")`.
pub const VEHICLE_LABEL: u32 = 0x2B8D_1FDF;

/// What [`ai_agent_readiness`] reads of a rider: the vehicle its seat is in, and whether the rider
/// carries the label [`VEHICLE_LABEL`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeatedIn {
    pub vehicle: u32,
    pub vehicle_label: bool,
}

/// `FUN_822FACE8` (x360; the check behind the deferral of a request for the full agent, PROVEN from
/// its disassembly `0x822FACE8`..`0x822FAE58`) for the human of GUID `guid` and entity `entity`. Ready
/// is A and B:
///
/// - A: the entity's PhysicsActor (`FUN_82184598`) exists and its link count (`+0x50`, the owner's
///   list count, [`crate::havok::Links::owner_links`]) is above 0. Here the actor is the entity's
///   [`HumanPhysicsActor`](mercs2_physics::hkp::character::HumanPhysicsActor) with its phantom's link.
/// - B: the getter `FUN_8217DA80` (index 2 at container `+0x50` by the key, then the record's index-1
///   key `[+0x44][[+0x64][slot]]`) on container `0x836540FC` (RiderLink, stride 12: the PC seat entry
///   reads RiderLink's index 2 `0xDF8458` for the rider's seat at `0x53A55C`) gives the rider's seat;
///   the same getter on `0x83653DF8` (SeatLink, stride 8) gives the seat's vehicle. With both, the walk
///   of the rider's Label records (container `0x83653C4C`) stops at the first [`VEHICLE_LABEL`] and B
///   is then the vehicle's actor existing with links. Otherwise B holds.
///
/// The port's seat is its vehicle and seat code (no seat object), so `seat` carries the vehicle
/// directly. A vehicle's actor with links is its owner's link list in the Havok world: a boat's and a
/// built car's (`crate::havok::HavokGame::sync_cars`, from the step after its spawn); a vehicle the port
/// builds no links for (a tank, a helicopter, a car that could not be built) leaves a labelled rider
/// not ready, its request pending.
pub fn ai_agent_readiness(
    ecs: &mercs2_core::World,
    game: &crate::havok::HavokGame,
    entity: Option<mercs2_core::Entity>,
    guid: u32,
    seat: Option<SeatedIn>,
) -> crate::ai::AgentReadiness {
    use mercs2_physics::hkp::character::HumanPhysicsActor;
    let a = entity.is_some_and(|e| ecs.get::<&HumanPhysicsActor>(e).is_ok()) && !game.links.owner_links(guid).is_empty();
    let b = match seat {
        Some(SeatedIn { vehicle, vehicle_label: true }) => !game.links.owner_links(vehicle).is_empty(),
        _ => true,
    };
    if a && b {
        crate::ai::AgentReadiness::Ready
    } else {
        crate::ai::AgentReadiness::NotReady
    }
}

/// Step 4 of [`ai_listener_complete`]: the group, then setLayerAndGroup(−1, group) on the one link
/// of the entity's human actor, if it has one.
pub(crate) fn ai_listener_physics_groups(
    ecs: &mut mercs2_core::World,
    game: &mut crate::havok::HavokGame,
    world: &mut mercs2_physics::hkp::HavokWorld,
    ai: &crate::ai::AiWorld,
    entity: mercs2_core::Entity,
) -> Result<(), String> {
    use mercs2_physics::hkp::character::HumanPhysicsActor;
    let group = ai.physics_group;
    let Ok(actor) = ecs.get::<&HumanPhysicsActor>(entity) else { return Ok(()) };
    game.set_human_layer_and_group(world, &actor, None, Some(group))
}

/// One seat change of `Vehicle.Enter` / `Vehicle.Exit` as it treats the rider's physics actor, for an
/// entity that has one (each arm first finds the rider's PhysicsActor of kind 1 and does nothing without
/// it): `left` is the seat the rider is exited from first ([`Riding::OnFoot`] when none), `taken` the seat
/// it is seated in ([`Riding::OnFoot`] when none). This is the immediate seat `FUN_00539FF0`'s one path
/// (`Vehicle.Enter`'s binding `0x5E8060` with `bImmediate` set, `0x5E81D8`): a rider whose RiderLink owner
/// is set and is not the new seat goes through the immediate exit first (`0x53A111..0x53A13F`), one
/// seated again in the seat it holds does not (`0x53A13A`), then the seat complete; `Vehicle.Exit` is the
/// immediate exit alone. The caller passes `left` accordingly, as
/// [`StreamingWorld::immediate_seat`](crate::game_world::StreamingWorld::immediate_seat) does for the links.
/// The seat-to-seat move `FUN_00540B28` (its `bIsRiderVulnerable` toggle `0x540FC6`..`0x54107B`) is
/// `Vehicle.TransferToSeat`'s (`0x540990` → `0x540B10`) and the rider states' (`0x5354A0`, `0x53F400`),
/// not `Vehicle.Enter`'s. Each arm reads its seat's `SeatParameters` record, which must exist (a seat
/// template without it is an error, where the exe reads through a null record).
///
/// - Exit (`0x534FDD`..`0x535113`, in the leave's unlink `FUN_00534BE0`): the actor is no longer seated,
///   then the physics goes on when the seat lacks `bIsRiderVulnerable`. The exe keeps `+0x224` set when
///   the rider's RTHuman record (container `0x17BF9C8`) has bit `0x200` and not bit `0x400` of its word
///   `+0x3C`; the port holds no RTHuman flags, and that bit's writer is not read, so the exit always
///   clears it.
/// - Entry (the seat complete `FUN_0053A460`, `0x53A592`..`0x53A5C8`): the physics goes off when the seat
///   lacks `bIsRiderVulnerable`; the actor is seated (the RiderLink add `FUN_00534A50`, `0x534BAD`).
pub fn change_seat(
    ecs: &mut mercs2_core::World,
    game: &mut crate::havok::HavokGame,
    world: &mut mercs2_physics::hkp::HavokWorld,
    entity: mercs2_core::Entity,
    left: Riding,
    taken: Riding,
) -> Result<(), String> {
    use mercs2_physics::hkp::character::HumanPhysicsActor;
    let Ok(mut actor) = ecs.get::<&mut HumanPhysicsActor>(entity) else { return Ok(()) };
    let vulnerable = |seat: Option<mercs2_formats::seat_link::SeatFlags>, at: &str| {
        seat.map(|s| s.rider_vulnerable).ok_or_else(|| format!("{at}: the seat's template has no SeatParameters record"))
    };
    let p = actor.phantom();
    if let Riding::Seated(seat) = left {
        actor.seated = false;
        if !vulnerable(seat, "0x535103")? {
            game.phantom_physics_on(world, p)?;
        }
    }
    if let Riding::Seated(seat) = taken {
        if !vulnerable(seat, "0x53A592")? {
            game.phantom_physics_off(world, p)?;
        }
        actor.seated = true;
    }
    Ok(())
}

/// The destruction of `entity`'s human physics actor ([`crate::havok::HavokGame::remove_human`]):
/// its phantom out of the world, its link and its references gone. An entity without an actor is an
/// error.
pub fn remove_human(
    ecs: &mut mercs2_core::World,
    game: &mut crate::havok::HavokGame,
    world: &mut mercs2_physics::hkp::HavokWorld,
    entity: mercs2_core::Entity,
) -> Result<(), String> {
    use mercs2_physics::hkp::character::HumanPhysicsActor;
    let actor = ecs.remove_one::<HumanPhysicsActor>(entity).map_err(|e| format!("human entity {entity:?} has no physics actor to remove: {e}"))?;
    game.remove_human(world, actor)
}

/// What one drain of human ops did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HumanOpCounts {
    /// Humans activated.
    pub activated: usize,
    /// Of those, the ones activated in a seat with an Ai record whose word 0 is above 0.
    pub seated_with_ai: usize,
    /// Of those with such a record, the ones whose full-agent request stays pending.
    pub pending: usize,
    /// Humans removed.
    pub removed: usize,
    /// Per human whose HumanAnimationSystem complete ran, its GUID and the `RuntimeInventory` it found then: `None`
    /// without a record, else the record's equipped primary (`+0`), what the controller's soldier node Init reads
    /// (`0x73BBC6..0x73BBDD`: no record and `+0` = 0 both keep the default class `0xD20EC345`).
    pub idx42_inventory: Vec<(u32, Option<Option<mercs2_core::Entity>>)>,
    /// The unported listeners the activations' completes went past, `(guid, template, listener)` in the order reached
    /// ([`run_human_listeners`]); the caller logs them ([`log_unported_listener`]).
    pub unported: Vec<(u32, u32, u8)>,
    /// The humans whose complete reached the ObjectScript listener (idx 89, after EquipmentLink's), in the order reached:
    /// the caller queues each one's `OnActivate` ([`crate::game_world::StreamingWorld::queue_object_script_activate`]).
    pub object_scripts: Vec<u32>,
}

/// The listener-order run of one human's complete from `_HumanPhysics`' listener on, as its
/// [`crate::game_world::HavokOp::ActivateHuman`] holds them: each listener in `listeners` in turn
/// ([`crate::game_world::ACTIVATION_LISTENERS`]' order, `0x4F8114..0x4F815D`), `run` called with each ported one
/// (`_HumanPhysics` 16, Ai 21, HumanAnimationSystem 42, EquipmentLink 81), a default complete (`0x848E30`, `ret 4`)
/// skipped as the exe's does nothing, and any other, an unported system the complete goes past, returned in the order
/// reached. A listener index past the array is an error.
pub fn run_human_listeners(guid: u32, listeners: &[u8], mut run: impl FnMut(u8) -> Result<(), String>) -> Result<Vec<u8>, String> {
    use crate::game_world::{
        ACTIVATION_LISTENERS, DEFAULT_COMPLETE, LISTENER_AI, LISTENER_EQUIPMENT_LINK, LISTENER_HUMAN_ANIMATION_SYSTEM, LISTENER_HUMAN_PHYSICS,
        LISTENER_OBJECT_SCRIPT,
    };
    let mut unported = Vec::new();
    for &i in listeners {
        let l = ACTIVATION_LISTENERS
            .get(usize::from(i))
            .ok_or_else(|| format!("human 0x{guid:08X}: listener {i} is past the activation array's {} rows", ACTIVATION_LISTENERS.len()))?;
        match i {
            LISTENER_HUMAN_PHYSICS | LISTENER_AI | LISTENER_HUMAN_ANIMATION_SYSTEM | LISTENER_EQUIPMENT_LINK | LISTENER_OBJECT_SCRIPT => run(i)?,
            _ if l.complete == DEFAULT_COMPLETE => {}
            _ => unported.push(i),
        }
    }
    Ok(unported)
}

/// The log line of an unported listener a human's complete went past ([`HumanOpCounts::unported`]), once per complete
/// address in `logged`: the listener, its complete, the system and the stream that owns it, and the human it was first
/// reached for. The complete goes on as the caller would see that system doing nothing.
pub fn log_unported_listener(guid: u32, template: u32, listener: u8, logged: &mut std::collections::BTreeSet<u32>) {
    let l = crate::game_world::ACTIVATION_LISTENERS[usize::from(listener)];
    if !logged.insert(l.complete) {
        return;
    }
    let system = match l.complete {
        0x0066_B950 => "the Stimulus complete (walks Pickup 0xDF7908, FUN_00588C80, FUN_0042F310); stream ai",
        0x0066_8A30 => "a bone controller's complete, FUN_006682F0 (BoneControllerRuntime / MaterialControllerRuntime, each when absent); stream anim",
        0x0066_DAF0 => "the SoundEffect complete (RuntimeSoundEffect, add 0x66DC23); stream audio",
        0x0066_C2D0 => "the ObjectScript complete (the script's OnActivate); no stream assigned",
        _ => "no stream assigned",
    };
    println!(
        "[unported] 0x{:08X} human 0x{guid:08X} (template 0x{template:08X}): activation listener {listener} (name 0x{:08X}) complete: {system}; the complete goes on",
        l.complete, l.name
    );
}

/// One drain of the human ops ([`crate::game_world::StreamingWorld::take_human_ops`]), in order. Each drain runs after
/// the stream step or the activation that queued its ops: in play, in the activation window (`FUN_004F8460` at
/// `0x4C998F`, after the population update `0x4C9970`). An activation runs the rest of the human's complete in the
/// exe's listener order ([`run_human_listeners`]): `_HumanPhysics` (idx16, [`activate_human`]), `Ai` (idx21,
/// [`ai_listener_complete`]), the HumanAnimationSystem's controller (idx42, [`crate::spawn::human_animation_complete`])
/// and EquipmentLink (idx81, [`crate::combat::inventory::equipment_link_complete`], the `RuntimeInventory`), with the
/// human's seat read when the drain runs: `riding_of(guid)` for the actor, the agents' `hsm_of(guid)` for the
/// HumanStateMachine idx42 creates ([`AgentWorld`]), `seated_in(guid)` for the
/// readiness; the Ai complete reads the dead latch (SceneObject `+0x1A` bit 0) the op took at the complete. A removal takes the human's actor out of the Havok world
/// ([`remove_human`]) and despawns the entity, unless it carries records, which stay bound under the same handle
/// ([`crate::game_world::release_human`]). A body op here is an error: body ops are drained with the streamer's Havok
/// deltas.
pub fn apply_human_ops(
    ecs: &mut mercs2_core::World,
    game: &mut crate::havok::HavokGame,
    world: &mut mercs2_physics::hkp::HavokWorld,
    ai: &mut crate::ai::AiWorld,
    ops: Vec<crate::game_world::HavokOp>,
    riding_of: &mut dyn FnMut(u32) -> Result<Riding, String>,
    seated_in: &dyn Fn(u32) -> Result<Option<SeatedIn>, String>,
    agents: &mut AgentWorld,
) -> Result<HumanOpCounts, String> {
    use crate::game_world::{HavokOp, LISTENER_AI, LISTENER_EQUIPMENT_LINK, LISTENER_HUMAN_ANIMATION_SYSTEM, LISTENER_HUMAN_PHYSICS, LISTENER_OBJECT_SCRIPT};
    let mut n = HumanOpCounts::default();
    for op in ops {
        match op {
            HavokOp::ActivateHuman { entity, guid, template, physics, position, rotation, ai_record, dead, listeners, controller, state_table } => {
                let mut controller = controller;
                let mut state_table = Some(state_table);
                let mut riding = None;
                let idx42 = &mut n.idx42_inventory;
                let scripts = &mut n.object_scripts;
                let unported = run_human_listeners(guid, &listeners, |i| match i {
                    LISTENER_HUMAN_PHYSICS => {
                        let r = riding_of(guid)?;
                        riding = Some(r);
                        activate_human(ecs, game, world, entity, guid, &physics, position, r)
                    }
                    LISTENER_AI => ai_listener_complete(ecs, game, world, ai, entity, guid, ai_record, dead, seated_in(guid)?, agents),
                    LISTENER_HUMAN_ANIMATION_SYSTEM => {
                        let hsm_of = agents.hsm_of.ok_or_else(|| format!("idx42 (0x667E18): human 0x{guid:08X}'s complete and no HumanStateMachine creation read attached to the drain"))?;
                        let created = hsm_of(guid)?;
                        let c = controller.take().ok_or_else(|| format!("idx42 (0x667CB0): human 0x{guid:08X}'s complete queued no HumanAnimationControllerNEW"))?;
                        let held = ecs.get::<&crate::combat::components::RuntimeInventory>(entity).ok().map(|inv| inv.equipped_primary);
                        idx42.push((guid, held));
                        // The acquired table goes in as +0x0C before the setter (0x667DF7 / 0x667F10).
                        let table = state_table.take().ok_or_else(|| format!("idx42: human 0x{guid:08X}'s HumanStateTable was taken twice"))?;
                        let human = crate::spawn::Idx42Human { physics: &physics, orientation: rotation.to_array(), table };
                        crate::spawn::human_animation_complete(ecs, &mut game.transition_queue, entity, *c, human, created, agents)
                    }
                    LISTENER_EQUIPMENT_LINK => match agents.equipment.as_mut() {
                        Some(complete) => complete(ecs, entity),
                        None => crate::combat::inventory::equipment_link_complete(ecs, entity),
                    }
                    .map_err(|e| format!("0x{guid:08X}: {e}")),
                    LISTENER_OBJECT_SCRIPT => {
                        scripts.push(guid);
                        Ok(())
                    }
                    _ => Err(format!("human 0x{guid:08X}: listener {i} reached the drain's ported arms")),
                })?;
                n.unported.extend(unported.into_iter().map(|i| (guid, template, i)));
                n.activated += 1;
                if ai_record.is_some_and(|w| w > 0) {
                    if matches!(riding, Some(Riding::Seated(_))) {
                        n.seated_with_ai += 1;
                    }
                    if ai.state_record(guid).is_some_and(|r| r.phase() == crate::ai::state_record::PHASE_PENDING) {
                        n.pending += 1;
                    }
                }
            }
            // A human the population retired in this step after the streamer queued its removal is gone
            // already ([`crate::runtime::GameRuntime::tick_population`] removed its actor).
            HavokOp::RemoveHuman { entity } if !ecs.contains(entity) => {}
            HavokOp::RemoveHuman { entity } => {
                // The HumanAnimationSystem deactivate 0x6686F0's HumanStateMachine part (0x6681C0 at 0x6687FC).
                let key = ecs.get::<&crate::spawn::HumanAnimationControllerNEW>(entity).ok().map(|c| c.guid);
                if let Some(guid) = key {
                    crate::spawn::hsm_deactivate(ecs, &mut game.ai_ring, entity, guid)?;
                }
                if let Ok(c) = ecs.get::<&crate::spawn::HumanAnimationControllerNEW>(entity) {
                    if let Some(crate::spawn::StanceNode::Soldier(p)) = &c.node {
                        println!(
                            "[unported] 0x0068C070 human 0x{:08X}: its soldier node (pool wrapper {}) goes with the entity; the soldier pool's release 0x68C070 (reached from the HumanAnimationSystem deactivate 0x6686F0, path not read) is not ported (stream anim); the pool's used list keeps the wrapper",
                            c.guid, p.wrapper
                        );
                    }
                }
                remove_human(ecs, game, world, entity)?;
                if !crate::game_world::carries_records(ecs, entity) {
                    ecs.despawn(entity).map_err(|e| format!("human entity {entity:?}: {e}"))?;
                }
                n.removed += 1;
            }
            HavokOp::Insert(unit, ..) | HavokOp::InsertOwner(unit, ..) | HavokOp::Remove(unit) | HavokOp::Rebuild(unit, ..) => {
                return Err(format!("unit 0x{unit:X}: a body op reached the human drain; body ops are drained with take_havok_ops"));
            }
            HavokOp::LinkEvent(event) => {
                return Err(format!("a link event (kind {}, object 0x{:08X}) reached the human drain; it is drained with take_havok_ops", event.kind, event.object));
            }
        }
    }
    Ok(n)
}

/// `FUN_822FAB50`, the AI manager's retry of the pending full-agent requests
/// ([`AiWorld::retry_pending`](crate::ai::AiWorld::retry_pending)), each with [`ai_agent_readiness`] of
/// its GUID's entity (`entity_of`, `None` for a GUID with none, which is not ready) and seat
/// (`seated_in`).
/// Its place in the frame is INFERRED: on x360 the AI manager's update `FUN_822F8010` calls it after
/// `FUN_822FA410` and before `FUN_822F7158`, reached through `FUN_822F7E28` from the master frame
/// `FUN_8221E340` early (after `FUN_8227A8C0` and `FUN_8220C598`, before `FUN_8245C740` and the player and
/// vehicle passes); none of those has a PC twin, so the port runs it once a step after the human-op
/// drain.
pub fn retry_pending_agents(
    ecs: &mercs2_core::World,
    game: &crate::havok::HavokGame,
    ai: &mut crate::ai::AiWorld,
    entity_of: &dyn Fn(u32) -> Option<mercs2_core::Entity>,
    seated_in: &dyn Fn(u32) -> Result<Option<SeatedIn>, String>,
    agents: &mut AgentWorld,
) -> Result<(), String> {
    let inputs = |g: u32| (agents.inputs_of)(ecs, g);
    ai.retry_pending(
        |guid| Ok(ai_agent_readiness(ecs, game, entity_of(guid), guid, seated_in(guid)?)),
        &mut crate::ai::AgentBuild { rng: &mut *agents.rng, inputs: &inputs },
    )
}

/// Every human on foot has its proxy put at its entity's position (`Transform` translation, its
/// feet) through the proxy's setPosition ([`crate::havok::HavokGame::move_human`]). The exe moves an
/// on-foot human's proxy in its character pass (`FUN_00429A90`), which a seated human skips
/// (`FUN_00428C70` returns through `FUN_004287E0` when `+0x224` is set); the port's on-foot move is
/// `mercs2_player`'s controller, whose result is the entity's position.
pub fn follow_humans(ecs: &mercs2_core::World, game: &mut crate::havok::HavokGame, world: &mut mercs2_physics::hkp::HavokWorld) {
    use mercs2_physics::hkp::character::HumanPhysicsActor;
    for (actor, t) in ecs.query::<(&HumanPhysicsActor, &mercs2_core::Transform)>().without::<&crate::ragdoll::Ragdolled>().iter() {
        if actor.seated {
            continue;
        }
        game.move_human(world, actor, t.translation);
    }
}

/// Which humans [`character_pass`] moves: the exe's one pass runs every human at once, the port's on-foot steps
/// run the player's before its camera and the others' after it.
pub enum Walkers<'a> {
    /// The hero, whose step its player's controller ran.
    Hero(&'a mut crate::player::PlayerController),
    /// Every other human on foot ([`move_unpossessed_humans`]); the entity is the hero's.
    Others(Option<mercs2_core::Entity>),
}

/// The character pass `0x429A90` ([`mercs2_physics::hkp::character::character_pass`]) for `who`, after their
/// steps against the fixed world: each is cast from where its proxy is to where its step put it against the
/// moving bodies (vehicles, dynamic props, other humans), slides along them, is carried or pushed by them, and
/// pushes them. The proxy ends where the human does. A seated human skips it, as `FUN_00428C70` does.
/// `dt` is the frame's time.
pub fn character_pass(ecs: &mut mercs2_core::World, game: &mut crate::havok::HavokGame, world: &mut mercs2_physics::hkp::HavokWorld, who: Walkers, dt: f32) {
    use mercs2_physics::hkp::character::{character_pass, HumanMove, HumanMoved, HumanPhysicsActor};
    let hero = match &who {
        Walkers::Hero(c) => c.entity,
        Walkers::Others(hero) => *hero,
    };
    let moved: Vec<(mercs2_core::Entity, HumanMoved)> = {
        let mut query = ecs.query::<(mercs2_core::Entity, &mut HumanPhysicsActor, &mercs2_core::Transform, Option<&UnpossessedStep>)>().without::<&crate::ragdoll::Ragdolled>();
        let mut entities = Vec::new();
        let mut moves = Vec::new();
        for (e, actor, t, step) in query.iter() {
            let controller = match &who {
                Walkers::Hero(c) if hero == Some(e) => Some(&**c),
                Walkers::Others(_) if hero != Some(e) => step.and_then(|s| s.0.as_ref()),
                _ => continue,
            };
            if actor.seated {
                continue;
            }
            let (on_ground, on_body) = controller.map_or((true, false), |c| c.standing());
            let gravity = controller.map_or(actor.gravity, |c| c.physics().gravity);
            entities.push(e);
            let from = controller.map(|c| c.stepped_from());
            moves.push(HumanMove { actor, from, target: t.translation, gravity, floor: (on_ground && !on_body).then_some(t.translation.y), on_body });
        }
        let (moved, refused) = character_pass(world, &mut moves, dt, &mut game.links);
        log_unported_pairs(refused);
        entities.into_iter().zip(moved).collect()
    };
    match who {
        Walkers::Hero(c) => {
            for (_, m) in moved.iter().filter(|(_, m)| m.touched) {
                c.moved(ecs, m.position, m.velocity, m.carried);
            }
        }
        Walkers::Others(_) => {
            for (e, m) in moved.iter().filter(|(_, m)| m.touched) {
                let held = ecs.get::<&mut UnpossessedStep>(*e).ok().and_then(|mut s| s.0.take());
                if let Some(mut c) = held {
                    c.moved(ecs, m.position, m.velocity, m.carried);
                    if let Ok(mut s) = ecs.get::<&mut UnpossessedStep>(*e) {
                        s.0 = Some(c);
                    }
                } else if let Ok(mut t) = ecs.get::<&mut mercs2_core::Transform>(*e) {
                    t.translation = m.position;
                }
            }
        }
    }
}

/// Says once for each pair of shapes the character's cast has no ported agent for; such a body stays open to
/// walk through.
fn log_unported_pairs(refused: Vec<String>) {
    static SAID: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
    if refused.is_empty() {
        return;
    }
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    for why in refused {
        if !said.contains(&why) {
            println!("[unported] 0x8217AF78 (x360-retail; no pc-v10 twin in the match graph) the character's cast: {why} (stream ground); the human passes through that shape");
            said.insert(why);
        }
    }
}

/// What a mind last ordered its body to do: the records of kinds 1 to 3 (`0x426D90`), the same the player's mapper makes.
#[derive(Clone, Copy, Default)]
pub struct BodyOrders(pub crate::player::LocomotionInput);

/// The character step's state of a human no player possesses ([`move_unpossessed_humans`]); none while it rides.
struct UnpossessedStep(Option<crate::player::PlayerController>);

/// The gait of a human no player possesses (`RTHuman +0x3C` bits 2 to 4); 0 while he rides or has not stepped yet.
pub fn gait_of(ecs: &mercs2_core::World, human: mercs2_core::Entity) -> u8 {
    ecs.get::<&UnpossessedStep>(human).ok().and_then(|s| s.0.as_ref().map(|p| p.gait as u8)).unwrap_or(0)
}

/// The character step of every human on foot but `possessed`, whose step its player's controller runs: each
/// stands on the ground under it or falls to it ([`crate::player::PlayerController::advance_unposted`]).
/// `physics_of` answers the `_HumanPhysics` record of a human's key. A seated human skips the step
/// (`FUN_00428C70` returns through `FUN_004287E0` when `+0x224` is set) and starts a new one on foot again. A
/// human with no key is an error, as in [`humans_commit_rows`]. Answers what the steps posted to the state machines
/// (`0x423D10`), as records of the ring.
pub fn move_unpossessed_humans(
    ecs: &mut mercs2_core::World,
    guids: &mercs2_core::GuidMap,
    possessed: Option<mercs2_core::Entity>,
    physics_of: &dyn Fn(u32) -> Result<mercs2_formats::human_physics::HumanPhysics, String>,
    q: &dyn LocomotionQuery,
    dt: f32,
) -> Result<Vec<[u32; 3]>, String> {
    use mercs2_physics::hkp::character::HumanPhysicsActor;
    let mut posts = Vec::new();
    let humans: Vec<(mercs2_core::Entity, bool, Vec3)> = ecs
        .query::<(mercs2_core::Entity, &HumanPhysicsActor, &mercs2_core::Transform)>()
        .without::<&crate::ragdoll::Ragdolled>()
        .without::<&crate::havok::PhysicsOff>()
        .iter()
        .filter(|(e, ..)| Some(*e) != possessed)
        .map(|(e, actor, t)| (e, actor.seated, t.translation))
        .collect();
    for (e, seated, pos) in humans {
        let (has_component, held) = match ecs.get::<&mut UnpossessedStep>(e) {
            Ok(mut s) => (true, s.0.take()),
            Err(_) => (false, None),
        };
        if seated {
            continue;
        }
        let mut step = match held {
            Some(c) => c,
            None => {
                let key = guids.key_of(e).ok_or_else(|| format!("the human {e:?} on foot has no key"))?;
                let mut c = crate::player::PlayerController::new(pos);
                c.entity = Some(e);
                // `PA+0x418` is an `Ai` record of his (`0x42635E`); every human template read has one
                c.minded = true;
                c.activate(physics_of(key)?);
                c
            }
        };
        // A driven action moves the body by its clip's root (0x428D10 -> 0x428860): swept to the root's place in the plane and
        // turned with it; the step below keeps the feet on the ground. The speed limit of 0x42895A is not modelled.
        let target = ecs.get::<&crate::spawn::HumanAnimationControllerNEW>(e).ok().and_then(|c| c.root_motion).map(|r| r.target());
        if let Some((to, turned)) = target {
            let p = *step.physics();
            let way = Vec3::new(to.x - pos.x, 0.0, to.z - pos.z);
            let at = if way.length_squared() > 0.0 { q.move_character(pos, way, p.proxy_capsule_radius, p.proxy_capsule_height, 0.5) } else { pos };
            if let Ok(mut t) = ecs.get::<&mut mercs2_core::Transform>(e) {
                t.translation = Vec3::new(at.x, t.translation.y, at.z);
                t.rotation = turned;
            }
        }
        let orders = ecs.get::<&BodyOrders>(e).map(|b| b.0).ok();
        match orders {
            Some(input) => step.advance_posted(ecs, input, q, dt),
            None => step.advance_unposted(ecs, q, dt),
        }
        if !step.posts.is_empty() {
            let key = guids.key_of(e).ok_or_else(|| format!("the human {e:?} on foot has no key"))?;
            posts.extend(step.posts.drain(..).map(|event| [key, event, 0]));
        }
        if has_component {
            ecs.get::<&mut UnpossessedStep>(e).map_err(|err| format!("the human {e:?}: {err}"))?.0 = Some(step);
        } else {
            ecs.insert_one(e, UnpossessedStep(Some(step))).map_err(|err| format!("the human {e:?}: {err}"))?;
        }
    }
    Ok(posts)
}

/// The human actor's write-back of its SceneObject row (`0x432CD0`, a slot of the PhysicsActor
/// vtables `0xBA8EA0`..`0xBAA2E8`): `[0x19C6158]` ← the actor's key (`+0x10`, `0x432D1C`..`0x432D24`),
/// SetTransform `0x6658B0` of the key with the actor's transform (`0x432D29`), `[0x19C6158]` ← 0
/// (`0x432D32`). The physics listener skips that key (`0x434EAF`); the link tree's hears it, and the next
/// pass places what the human holds ([`mercs2_core::GuidMap::commit_actor_transform`]). Here every human on
/// foot commits its entity's `Transform`, the result of the port's on-foot move (`mercs2_player`'s
/// controller). A seated human's row is the link solve's ([`crate::link_tree`]).
///
/// A key without a row gets one: SetTransform starts from the default record (`0x6658C0`..`0x6658D4`:
/// template 0, `+0x18` = `0x0FFF`, so activation state 0 and in no grid block; `+0x1B` = `0x40`), copies
/// the old row over it only when the key has one (`0x64A090`, `0x6658E0`..`0x66591C`), and the
/// container's set-or-overwrite `0x64A600` (`0x63D9D2`) inserts it. The set then calls each listener's
/// add slot `+4` (`0x63DA10`..`0x63DA1D`) where an overwrite calls `+8` (`0x63DA38`..`0x63DA45`); the
/// port runs no add listener for that row (stand-in: the listeners' add bodies are not ported). An
/// on-foot human whose entity has no key (one the delete queue destroyed, its actor waiting for the drain) commits nothing.
///
/// Departure: the exe commits in the actor's POST, after the character step; the port commits
/// once a frame after the `mercs2_player` move, before the Havok step.
pub fn humans_commit_rows(ecs: &mercs2_core::World, guids: &mut mercs2_core::GuidMap) -> Result<(), String> {
    use mercs2_physics::hkp::character::HumanPhysicsActor;
    for (e, actor, t) in ecs.query::<(mercs2_core::Entity, &HumanPhysicsActor, &mercs2_core::Transform)>().iter() {
        if actor.seated {
            continue;
        }
        // A human the delete queue destroyed (`Object.Remove`, `FUN_004F2BB0`): the exe destroys its actor in the destroy
        // itself, the port's drain removes it at the next presented step (`release_human`), so its key is already
        // unbound and its row gone. It commits nothing.
        let Some(key) = guids.key_of(e) else { continue };
        let (pos, quat) = (t.translation.to_array(), t.rotation.to_array());
        if !guids.commit_actor_transform(key, pos, quat) {
            guids.set_scene(key, mercs2_core::SceneRow { pos, quat, template: 0, state: 0 });
        }
    }
    Ok(())
}

/// The link solve's push of each seated human's transform into its actor (`0x4FC470`, body
/// `0x4FC47C`..`0x4FCC8F`). A seated rider is a link child of its vehicle (both captured seated
/// heroes' keys are in the child map `0xDF9160`); the solve runs when its root's SceneObject row
/// changes (listener `0xDCEBF0`, slot 2 `0x4FD400` → request `0x4FC2B0` → job `0x4FD190`) and
/// writes each child's SceneObject row in place (`0x4FCA33`..`0x4FCAA4`, no container set, so no
/// listener hears it) and, when the child has one (`0x4FCA33`), its RuntimeSceneObject record `0xDF9C90`
/// (`0x4FCAAB`..`0x4FCAF1`: the float position and quaternion; [`crate::link_tree::solve`]). Then, while
/// the child's actor's physics is on (`+0x130`, `0x4FCBA5`;
/// [`crate::havok::HavokGame::phantom_physics_is_on`]), the actor's SetTransform
/// ([`crate::havok::HavokGame::transform_human`]) of the solve's own float transform on its stack, not the
/// record (`0x4FCBC2`: `push -1`, then `lea eax,[esp+0x1c]` = `[esp+0x18]`): at once on the main
/// thread (`0x4FCBBA`..`0x4FCBCB`), else as a record of the deferred list `[0x1175D60]` that the next
/// solve on the main thread replays first (`0x4FC487`..`0x4FC4D3`). The mid-mission capture's
/// seated hero (driver of a car whose rider is vulnerable, `+0x130` = 1) has the phantom motion of
/// its record `0x21176788` bit for bit; the new-game capture's (driver of the boat, `+0x130` = 0)
/// is 0.32 m from its record.
///
/// Here the rows (the writes of [`crate::link_tree::solve`]) are read once per call, after
/// the seat writes of the step, and pushed at once: a row's float [`mercs2_core::SceneRow::quat`] and
/// position are the solve's transform. A seated human without an entity key or a SceneObject row is an
/// error.
pub fn seated_humans_follow_rows(
    ecs: &mercs2_core::World,
    guids: &mercs2_core::GuidMap,
    game: &mut crate::havok::HavokGame,
    world: &mut mercs2_physics::hkp::HavokWorld,
) -> Result<(), String> {
    use mercs2_physics::hkp::character::HumanPhysicsActor;
    for (e, actor) in ecs.query::<(mercs2_core::Entity, &HumanPhysicsActor)>().iter() {
        if !actor.seated {
            continue;
        }
        let key = guids.key_of(e).ok_or_else(|| format!("seated human {e:?} has no entity key"))?;
        let row = guids.scene(key).ok_or_else(|| format!("seated human 0x{key:08X} has no SceneObject row"))?;
        if game.phantom_physics_is_on(actor.phantom())? {
            game.transform_human(world, actor, row.pos, row.quat);
        }
    }
    Ok(())
}

/// The physics listener on the SceneObject container (`0x434EA0`, vtable `0xBA91EC`, registered at
/// `0x432CE7`): for each SetTransform the container's set `0x63D9C0` hands it
/// ([`mercs2_core::GuidMap::take_transform_writes`]: Lua `Object.SetPosition` `0x5CCE00`, `SetYaw`
/// `0x5CD6A0`, `SetTransformToObject` `0x5CD1F0`, the seat code's commits `0x539820`..`0x53C05C`,
/// activation complete `0x4F8171`, …), the key's PhysicsActor (`0x432740`: `0x5857E0` on
/// `[0x245D6B8]`; none, nothing) takes the row as its reader gives it back (`0x434F10` → `0x434F80`,
/// [`mercs2_core::hibernation::scene_object_rotation`]) through its SetTransform
/// ([`crate::havok::HavokGame::transform_human`], slot `+0x84` `0x430540(transform, −1)`, which has no
/// physics-on test): a human's phantom follows every SetTransform of its key, seated or on foot,
/// except its own actor's commit ([`mercs2_core::GuidMap::set_transform_skipping_physics`]). A prop's
/// bodies ([`crate::havok::HavokGame::transform_unit`]) and a car's, tank's or helicopter's
/// ([`crate::havok::HavokGame::transform_vehicle`]) take it the same way.
///
/// Departure: the exe pushes inside each write (`0x63D9C0` calls `0x434EA0` synchronously); the port
/// pushes here, at the drain, in write order, so the phantom takes the same sequence of setTransforms
/// before the next Havok step. `0x432740` answers the ragdoll's actor while the ragdoll's `+0x130` is
/// set; the port has no ragdoll actor.
///
/// Returns the writes drained, and after them the actors' own commits ([`humans_commit_rows`]), for the
/// container's other listener the port has, the link tree's `0x4FD400`
/// ([`crate::game_world::StreamingWorld::link_tree_hears`]).
pub fn humans_take_row_writes(
    ecs: &mercs2_core::World,
    guids: &mut mercs2_core::GuidMap,
    game: &mut crate::havok::HavokGame,
    world: &mut mercs2_physics::hkp::HavokWorld,
) -> Vec<mercs2_core::TransformWrite> {
    use mercs2_physics::hkp::character::HumanPhysicsActor;
    let mut writes = guids.take_transform_writes();
    for w in &writes {
        let rotation = mercs2_core::hibernation::scene_object_rotation(w.quat);
        if game.transform_unit(world, w.key, w.pos, rotation) {
            continue;
        }
        let Some(e) = guids.entity_of(w.key) else { continue };
        if game.transform_vehicle(world, e, w.pos, rotation) {
            continue;
        }
        let Ok(actor) = ecs.get::<&HumanPhysicsActor>(e) else { continue };
        game.transform_human(world, &actor, w.pos, rotation);
    }
    writes.extend(guids.take_actor_commits());
    writes
}

/// The streamed scene, as the character controller needs to see it.
pub struct SceneLocomotion<'a> {
    /// The streamed collision world — walls/props/buildings, and the interior floor probe. This no longer
    /// carries terrain triangles: the hi-res terrain surface is the baked [`terrain`](Self::terrain)
    /// heightfield now (retail `hkpHeightFieldShape`), so the collider stays small.
    pub tris: &'a [[Vec3; 3]],
    /// The LOW-RES terrain heightmap — the far/fallback outdoor surface where no hi-res tile is resident.
    /// `None` indoors or before the world streams in.
    pub hmap: Option<&'a HeightMap>,
    /// The BAKED HI-RES terrain heightfield: the resident `terrainmesh` tiles' actual near surface
    /// (≈1 m above the low-res `hmap`), as an O(1) height grid rather than collision triangles. `None`
    /// indoors, on the static `--interior` boot, or before any hi-res tile has woken.
    pub terrain: Option<&'a crate::game_world::TerrainHeightField>,
    /// The loaded watermap. `None` when the level has no water data.
    pub water: Option<&'a mercs2_water::Watermap>,
}

impl PhysicsQuery for SceneLocomotion<'_> {
    fn raycast(&self, origin: Vec3, dir: Vec3, max: f32) -> Option<RayHit> {
        // `broadphase::raycast` yields the hit distance only; the controller does not read the normal or the
        // entity off this path, and inventing a normal would be worse than reporting the ray's own.
        mercs2_physics::broadphase::raycast(self.tris, origin, dir, max).map(|d| RayHit {
            point: origin + dir * d,
            normal: -dir,
            distance: d,
            entity: None,
        })
    }

    fn closest_point(&self, point: Vec3, max: f32) -> Option<ClosestPoint> {
        // Not used by on-foot locomotion. `StaticCollision` owns the real implementation; a caller
        // that needs proximity queries should take that instead of this adapter.
        let _ = (point, max);
        None
    }

    fn move_character(&self, pos: Vec3, delta: Vec3, radius: f32, height: f32, step: f32) -> Vec3 {
        // `follow_ground = false`: the controller owns the Y axis (jump / gravity / buoyancy), so the
        // swept move must not also snap to the floor or the two fight each other.
        mercs2_physics::broadphase::move_character(self.tris, pos, delta, radius, height, step, false)
    }
}

impl LocomotionQuery for SceneLocomotion<'_> {
    fn ground_height(&self, feet: Vec3, radius: f32, probe: f32) -> Option<f32> {
        // The terrain is ground only where the probe reaches it. Where it lies further below the feet
        // than `probe` (a room built above the terrain, a roof, a bridge deck), the only ground in reach
        // is the collision world's, probed from the feet.
        let hi = self.terrain.and_then(|t| t.height_at(feet.x, feet.z));
        let lo = self.hmap.map(|h| h.height_at_near(feet.x, feet.z, feet.y));
        let terrain_ground = hi.or(lo).filter(|g| *g >= feet.y - probe);
        if terrain_ground.is_none() {
            mercs2_physics::broadphase::ground_below(self.tris, feet, radius, probe)
        } else {
            // Ground with the terrain in reach has THREE sources that must agree with what's drawn:
            //  * the BAKED HI-RES terrain heightfield — the resident `terrainmesh` tiles' actual near
            //    surface (retail `hkpHeightFieldShape`), sampled O(1). This is the surface the hero
            //    stands on wherever a hi-res tile is resident (it sits ≈1 m above the low-res);
            //  * the LOW-RES terrain HEIGHTMAP — the far/fallback surface, used where no hi-res tile
            //    covers the XZ; and
            //  * the (now small, terrain-free) COLLISION SET — woken exterior props/buildings, so a
            //    prop floor / building step still grounds the feet.
            // Terrain surface = hi-res if a tile covers the feet, else the low-res heightmap. Then stand
            // on the HIGHER of that and the prop collider, so props on the terrain still block. The collider
            // probe starts a little ABOVE the feet (they may be grounded on the lower low-res surface) so
            // a prop surface just overhead is still caught. `height_at_near` keeps the low-res term's
            // overhang-aware pick.
            //
            // WHY a heightfield, not collision tris: feeding every resident hi-res tile's ~thousands of
            // triangles into the collider made the streamer rebuild a ~273k-tri broadphase FROM SCRATCH on
            // every terrain wake/hibernate (constant while moving). The baked heightfield reproduces the
            // exact same "stand on the hi-res surface" behaviour for free.
            let probe_origin = mercs2_core::glam::Vec3::new(feet.x, feet.y + 2.0, feet.z);
            let prop = mercs2_physics::broadphase::ground_below(self.tris, probe_origin, radius, probe + 2.0);
            match (terrain_ground, prop) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            }
        }
    }

    fn water_column(&self, x: f32, z: f32) -> Option<WaterColumn> {
        let s = self.water?.sample(x, z);
        s.is_water.then_some(WaterColumn { surface_height: s.surface_height })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exe's order of a complete: ascending in the activation array (`0x4F8114..0x4F815D` walks `[0xED3D20 + 4i]`
    /// from 0 up).
    fn in_array_order(calls: &[u8]) -> bool {
        calls.windows(2).all(|w| w[0] < w[1])
    }

    /// The listener sets of the mid-mission capture's humans (`npc_actors/activation.md` §1.2, PROVEN from their Flags
    /// records) from their signature bits ([`crate::game_world::listeners_of_signature`]): a soldier's (HibernationControl
    /// 87, ModelName 111, `_HumanPhysics` 205, Ai 0, Stimulus 171, HumanAnimationSystem 92, EquipmentLink 75, SoundEffect
    /// 159, ObjectScript 120) give its 10 listeners, HibernationControl's bit both of its listeners (3, 41); the hero's (no
    /// Ai, BoneCtrlStrapOn 21) its 10; bits no listener tests (the runtime ids 221, 222 the capture's soldiers hold) none.
    #[test]
    fn the_capture_humans_signatures_give_their_listener_sets() {
        use crate::game_world::listeners_of_signature;
        let soldier = [87, 111, 205, 0, 171, 92, 75, 159, 120, 221, 222];
        assert_eq!(listeners_of_signature(&soldier), [3, 4, 16, 21, 29, 41, 42, 81, 85, 89]);
        let hero = [87, 111, 205, 171, 92, 21, 75, 159, 120];
        assert_eq!(listeners_of_signature(&hero), [3, 4, 16, 29, 41, 42, 48, 81, 85, 89]);
    }

    /// A soldier's complete from `_HumanPhysics`' listener on calls the ported listeners in the array's order
    /// (`_HumanPhysics` 16, Ai 21, HumanAnimationSystem 42, EquipmentLink 81, ObjectScript 89), skips the default complete
    /// (HibernationControl's second, 41, `0x848E30`) and hands back the unported ones it went past (Stimulus 29,
    /// SoundEffect 85), in order. Negative control: the order the port ran before the listener-ordered complete (EquipmentLink's complete in
    /// the streaming world's, then the drain's 16, 21, 42) is not the array's order, by the same check.
    #[test]
    fn a_soldiers_complete_calls_its_listeners_in_the_arrays_order() {
        let mut calls = Vec::new();
        let unported = run_human_listeners(0x4000_0001, &[16, 21, 29, 41, 42, 81, 85, 89], |i| {
            calls.push(i);
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(calls, [16, 21, 42, 81, 89]);
        assert!(in_array_order(&calls));
        assert_eq!(unported, [29, 85]);
        let old_port = [81, 16, 21, 42];
        assert!(!in_array_order(&old_port), "negative control: the old order passes the check");
        assert!(run_human_listeners(0x4000_0001, &[99], |_| Ok(())).is_err(), "a listener past the array");
    }

    /// A flat floor of unit triangles at `y`, spanning the origin.
    fn floor(y: f32) -> Vec<[Vec3; 3]> {
        let mut tris = Vec::new();
        for xi in -3..3 {
            for zi in -3..3 {
                let (x0, x1) = (xi as f32, xi as f32 + 1.0);
                let (z0, z1) = (zi as f32, zi as f32 + 1.0);
                tris.push([Vec3::new(x0, y, z0), Vec3::new(x1, y, z0), Vec3::new(x1, y, z1)]);
                tris.push([Vec3::new(x0, y, z0), Vec3::new(x1, y, z1), Vec3::new(x0, y, z1)]);
            }
        }
        tris
    }

    /// Indoors the ground comes from the collision world; with no floor under the feet there is nothing
    /// to stand on and the controller falls.
    #[test]
    fn interior_ground_comes_from_the_collision_world() {
        let tris = floor(0.0);
        let q = SceneLocomotion { tris: &tris, hmap: None, terrain: None, water: None };
        let g = q.ground_height(Vec3::new(0.0, 1.0, 0.0), 0.35, 4.0);
        assert_eq!(g, Some(0.0), "stands on the floor");

        let empty: Vec<[Vec3; 3]> = Vec::new();
        let q = SceneLocomotion { tris: &empty, hmap: None, terrain: None, water: None };
        assert_eq!(q.ground_height(Vec3::new(0.0, 1.0, 0.0), 0.35, 4.0), None, "a gap -> falls");
    }

    /// A room built above the terrain (the PMC HQ interior stands some 57 m over the terrain beneath
    /// it): the terrain is out of the probe's reach, so the ground is the room's own floor, probed from
    /// the feet. A ledge inside the room that the feet are below is not ground, and off the floor's edge
    /// there is nothing in reach. The same world, the hero put down on the terrain: the terrain is ground
    /// again, with nothing said to the adapter in between.
    #[test]
    fn a_room_above_the_terrain_grounds_on_its_own_floor() {
        let mut tris = floor(450.0);
        tris.extend(floor(451.5));
        let field = terrain_field(393.0);
        let q = SceneLocomotion { tris: &tris, hmap: None, terrain: Some(&field), water: None };
        assert_eq!(q.ground_height(Vec3::new(0.0, 450.0, 0.0), 0.35, 4.0), Some(450.0), "the room's floor, not the ledge 1.5 m overhead");
        assert_eq!(q.ground_height(Vec3::new(6.0, 450.0, 0.0), 0.35, 4.0), None, "past the floor's edge: the terrain is 57 m down");
        assert_eq!(q.ground_height(Vec3::new(6.0, 393.0, 0.0), 0.35, 4.0), Some(393.0), "down on the terrain, the terrain");
        assert_eq!(q.ground_height(Vec3::new(6.0, 396.0, 0.0), 0.35, 4.0), Some(393.0), "and within the probe above it");
    }

    /// A baked hi-res terrain heightfield holding one flat tile at the given height, covering the origin.
    fn terrain_field(y: f32) -> crate::game_world::TerrainHeightField {
        use crate::game_world::{TerrainHeightField, TileHeightGrid};
        // A flat tile of world-space triangles spanning [-8, 8]² around the origin.
        let mut tris = Vec::new();
        for xi in -2..2 {
            for zi in -2..2 {
                let (x0, x1) = (xi as f32 * 4.0, xi as f32 * 4.0 + 4.0);
                let (z0, z1) = (zi as f32 * 4.0, zi as f32 * 4.0 + 4.0);
                tris.push([Vec3::new(x0, y, z0), Vec3::new(x1, y, z0), Vec3::new(x1, y, z1)]);
                tris.push([Vec3::new(x0, y, z0), Vec3::new(x1, y, z1), Vec3::new(x0, y, z1)]);
            }
        }
        let mut field = TerrainHeightField::default();
        field.insert(1, TileHeightGrid::bake(&tris).unwrap());
        field
    }

    /// Outdoors the rendered near surface is the resident hi-res `terrainmesh` tile — now a BAKED
    /// heightfield (retail `hkpHeightFieldShape`), NOT collision triangles. The hero grounds on that hi-res
    /// surface (≈1 m above the low-res), so the terrain heightfield term wins over a lower prop-collider floor.
    #[test]
    fn exterior_stands_on_the_hires_terrain_heightfield() {
        // Hi-res terrain surface at y=1, a (prop) collider floor at y=0. The hero stands on the HI-RES
        // surface, not the lower collider floor — the anti-sink behaviour, now heightfield-driven.
        let tri_floor = floor(0.0);
        let field = terrain_field(1.0);
        let q = SceneLocomotion {
            tris: &tri_floor,
            hmap: None,
            terrain: Some(&field),
            water: None,
        };
        assert_eq!(
            q.ground_height(Vec3::new(0.0, 1.5, 0.0), 0.35, 4.0),
            Some(1.0),
            "exterior ground follows the baked hi-res terrain heightfield, not the lower prop collider"
        );

        // With NO hi-res tile resident but a prop floor present, the feet still rest on the prop collider.
        let empty_field = crate::game_world::TerrainHeightField::default();
        let q = SceneLocomotion {
            tris: &tri_floor,
            hmap: None,
            terrain: Some(&empty_field),
            water: None,
        };
        assert_eq!(
            q.ground_height(Vec3::new(0.0, 1.0, 0.0), 0.35, 4.0),
            Some(0.0),
            "no hi-res tile here → prop collider still grounds the feet"
        );
    }

    /// With no terrain heightfield, no heightmap, and no collider surface under the feet there is nothing to
    /// stand on — the controller must fall rather than be snapped to y = 0.
    #[test]
    fn exterior_with_no_ground_source_falls() {
        let empty: Vec<[Vec3; 3]> = Vec::new();
        let q = SceneLocomotion { tris: &empty, hmap: None, terrain: None, water: None };
        assert_eq!(
            q.ground_height(Vec3::new(0.0, 1.0, 0.0), 0.35, 4.0),
            None,
            "no terrain, no heightmap and no collider surface -> a gap -> falls"
        );
    }

    /// A dry cell yields `None`, so the controller never needs a separate `is_water` predicate.
    #[test]
    fn water_column_is_none_when_dry_or_absent() {
        let tris = floor(0.0);
        let q = SceneLocomotion { tris: &tris, hmap: None, terrain: None, water: None };
        assert!(q.water_column(0.0, 0.0).is_none(), "no watermap loaded");

        let dry = mercs2_water::Watermap::uniform(5, 32.0, 100.0, false);
        let q = SceneLocomotion { tris: &tris, hmap: None, terrain: None, water: Some(&dry) };
        assert!(q.water_column(0.0, 0.0).is_none(), "loaded but dry");

        let wet = mercs2_water::Watermap::uniform(5, 32.0, 3.5, true);
        let q = SceneLocomotion { tris: &tris, hmap: None, terrain: None, water: Some(&wet) };
        assert_eq!(q.water_column(0.0, 0.0).map(|c| c.surface_height), Some(3.5));
    }
}
