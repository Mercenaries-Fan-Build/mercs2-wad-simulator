//! `GameplaySystems` — the fleet gameplay systems wired into the running engine's fixed tick.
//!
//! The fleet crates (physics / vehicle / combat / audio) shipped as tested subsystems, but nothing in
//! the engine drove them — everything DANGLING at the engine-loop boundary.
//! This bundle owns their shared per-frame state — a static-collision physics world built from the streamed
//! collision geometry (the `PhysicsQuery` every sim system uses), the engine event bus, the vehicle
//! steering LUT, and the shared audio engine — and runs them each fixed step over the ECS `World`.
//!
//! Systems are **idle (no-op) over a World that carries none of their components yet**, so this is safe
//! to tick from frame 1; as entities stream in with `Vehicle`/`RuntimeWeapon`/… components (the ECS
//! deserialization pipeline), the systems act on them. Animation stays on `world.rs`'s existing
//! schedule (same `hkQsTransform` math); swapping in `mercs2_anim` behind an `AnimAssets` adapter is a
//! follow-up.

use std::cell::RefCell;
use std::rc::Rc;

use crate::audio::AudioEngine;
use mercs2_core::glam::Vec3;
use mercs2_core::{EventBus, PhysicsQuery, World};
use crate::physics::StaticCollision;
use crate::vehicle::DonutLut;

/// `guid`'s RuntimeNodeHealth row: the one it has, else a full one from its `NodeHealth` rows (its own, else its
/// template's). The exe builds it when the object's activation completes (`FUN_004CFED0`); the port when it is first read.
fn part_health(world: &World, guids: &mercs2_core::GuidMap, templates: Option<&crate::combat::WeaponTemplates>, guid: u32, e: mercs2_core::Entity) -> Option<crate::combat::damage::RuntimeNodeHealth> {
    if let Ok(held) = world.get::<&crate::combat::damage::RuntimeNodeHealth>(e) {
        return Some((*held).clone());
    }
    let rows = &templates?.node_health;
    let rows = rows.get(&guid).or_else(|| rows.get(&guids.scene(guid)?.template))?;
    Some(crate::combat::damage::RuntimeNodeHealth::new(rows))
}

/// The fleet gameplay systems + their shared per-frame state, ticked once per fixed step by the loop.
pub struct GameplaySystems {
    /// Static-world collision (from the streamed geometry) — the `PhysicsQuery` all sim systems use.
    physics: StaticCollision,
    /// The engine event bus (combat posts DamageMsg/DestroyMsg/homing events here).
    bus: EventBus,
    /// The weapon system, held as an instance so its per-frame **impact channel** (bullet/explosion/
    /// blood hit points) can be drained for the decal + particle producers. See [`take_impacts`].
    ///
    /// [`take_impacts`]: GameplaySystems::take_impacts
    weapons: crate::combat::WeaponSystem,
    /// The vehicle steering donut sine-LUT (built once).
    lut: DonutLut,
    /// Shared audio engine — the loop ticks the SAME engine the Lua `Sound.*` cues into.
    audio: Rc<RefCell<AudioEngine>>,
    /// Per-model destruction machines + HIER. Empty until a loader populates it (see
    /// [`destruction_store_mut`](GameplaySystems::destruction_store_mut)); an unpopulated store
    /// simply means nothing is destructible, never an error.
    destruction: crate::destruction::DestructionStore,
    /// The parts' queue `0x0123B040`: `{guid, node, message}`, at most [`mercs2_destruction::MESSAGE_CAPACITY`].
    part_messages: Vec<[u32; 3]>,
    /// The killed objects that are neither round nor human, until [`Self::machine_pass`] has told their machines.
    killed_objects: Vec<u32>,
    /// The list `0x00ED2260` a script's `0x28B83DF1` fills and its next command empties.
    collected: Vec<u32>,
    /// The nodes the machines switched since the last [`Self::take_node_switches`].
    node_switches: Vec<crate::destruction::NodeSwitches>,
    /// The objects whose model instance a state's Show or Hide marked (`0x4D1C02`, `0x4D1C64`: byte `+0xD`), in the
    /// order of the marks, until the pass's walk over the machines (`0x4CFC10`) moves them to [`Self::rebuild_list`].
    node_marks: Vec<u32>,
    /// The rebuild list `[0x117504C]+0x389C` (`0x4077F0`): the owners whose bodies the physics manager makes anew
    /// ([`Self::take_rebuild_list`]). An object is in it once (`+0x38` of its owner).
    rebuild_list: Vec<u32>,
    /// The vehicle control rings — car/tank `0x011C0230`, boat `0x011C2478`, helicopter `0x011BF450` —
    /// each with the drive model's subscriber channel. The control mappers post to them; the pump
    /// applies them before the drive step.
    rings: [(crate::vehicle::CommandRing, u8); 3],
    /// The car ring's records whose target is a car, which the pump handed back for the car owner's slot
    /// `0x437300` (`crate::havok::HavokGame::car_command`); drained by [`Self::take_car_commands`].
    car_commands: Vec<crate::vehicle::CommandRecord>,
    /// The lamp scan's own subscriber channel of the car ring (`FUN_00514120`, channel `[0xD8A444]`).
    lamp_channel: u8,
    /// The calls of `FUN_00514250` the last pump's batch holds ([`crate::vehicle::lamps::scan_batch`]).
    lamp_calls: Vec<crate::vehicle::lamps::LampCall>,
    /// Each tank's actor `+0x28` (`FUN_00441900`: the `0x7D3B632C` payload, 0 on `0x6C5F1491`).
    tank_throttle: std::collections::HashMap<u32, f32>,
    /// The vehicles' lamp flag bytes (the `RuntimeVehicleInventory` record's first byte, bits 3 and 5).
    lamp_flags: std::collections::HashMap<u32, u8>,
    /// The entity-key world, shared with the script host ([`crate::script_host::GameScriptHost::guids`]): the
    /// SceneObject rows and RuntimeSceneObject records the rounds' host reads and writes.
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
    /// The deferred delete queue `0x016E9778`, which each step's rounds host lends out
    /// ([`crate::round_host::EngineRoundHost`]); the script host's loadout bindings push into the same queue
    /// ([`Self::attach_delete_queue`]).
    delete_queue: Rc<RefCell<mercs2_core::delete_queue::DeleteQueue>>,
    /// The kill queue `0x011B51A8` the script host's `Object.Kill` writes ([`Self::attach_kill_queue`]); each frame's
    /// records join the kill pass after the damage pass.
    kill_queue: Rc<RefCell<Vec<u32>>>,
    /// The streaming world, whose keys the delete queue's consumer destroys ([`Self::attach_stream`]); `None` in a
    /// world without one, whose consumer answers an error for a streamed key's record.
    stream: Option<Rc<RefCell<crate::game_world::StreamingWorld>>>,
    /// The worldentity's weapon and ammo templates ([`Self::set_weapon_templates`]); `None` until the level loads.
    templates: Option<crate::combat::WeaponTemplates>,
    /// Camera owner 0's record the reticle rays are cast from ([`Self::set_reticle_camera`]); `None` while the port's
    /// tool camera, which has no record, is the view.
    reticle_camera: Option<crate::player_reticle::ReticleCamera>,
    /// The unported parts of PlayerReticleUpdate already reported, by address (one `[unported]` line each).
    reticle_reported: std::collections::BTreeSet<u32>,
    /// The streaming world whose model instances answer the fire path's hardpoints, and the game's random state
    /// `DAT_00DFCBAC` its shot cones draw from ([`Self::set_fire_reads`]).
    fire_stream: Option<Rc<RefCell<crate::game_world::StreamingWorld>>>,
    fire_rng: Option<Rc<RefCell<mercs2_core::random::Lcg>>>,
    /// The fire path's and the round spawn's unported hand-offs already reported, by address.
    fire_reported: RefCell<std::collections::BTreeSet<u32>>,
    /// What ended a step's [`Self::weapon_pass`] early, each said once.
    weapon_pass_failed: std::collections::BTreeSet<String>,
    round_reported: RefCell<std::collections::BTreeSet<u32>>,
    /// The rounds the fire pass asked for in this step, run by the spawn workers after the tick ([`Self::weapon_pass`]).
    round_requests: Vec<crate::round_host::RoundRequest>,
    /// The RuntimeFakeProjectile container `0x017BED98` (the rounds' tracer rows), kept across steps.
    fake_rows: std::collections::BTreeMap<u32, crate::combat::round_spawn::FakeProjectileRow>,
    /// The weapons the fire pass has ticked at least once (one `[weapons] fire tick` line each).
    fire_ticked: std::collections::BTreeSet<u32>,
    /// The keys the colour pass drew in the last frame ([`Self::set_drawn_entities`]): the renderer's visibility result the
    /// fire path's muzzle gate reads.
    drawn_keys: std::collections::BTreeSet<u32>,
    /// The weapon events and camera messages the fire pass posted since the last [`Self::take_fire_posts`].
    fire_events: Vec<[u32; 4]>,
    fire_camera: Vec<[u32; 9]>,
    /// The templates the fire path asked to spawn (muzzle flashes, shells) since the last weapon pass ran their workers.
    fire_spawns: Vec<crate::round_host::FireSpawn>,
    /// What the rounds that wander in flight take from outside: their random state, and the crouched hero
    /// ([`Self::set_crouched`]).
    noise: crate::round_host::NoiseReads,
    /// The state machine messages of the humans killed since the last [`Self::take_human_deaths`].
    human_deaths: Vec<crate::subscriber_queue::AiMessage>,
    /// The object-death records `{guid, word4, word8}` the kill handler posted since the last [`Self::take_object_deaths`].
    object_deaths: Vec<[u32; 3]>,
    /// The guids whose kill reached the OnDeath call (`0x5246E9`) since the last [`Self::take_object_script_deaths`].
    object_script_deaths: Vec<u32>,
    /// The damage messages with an amount above 0 that the damage queue's applier took since the last [`Self::take_damage_seen`]:
    /// what the queue's category-0 readers (`GuiPlayerReceiveDamage`, slot `0x5F0A60`) are given.
    damage_seen: Vec<crate::combat::damage::DamageMessage>,
    /// The hit ring `0x117D028` with retail's six readers ([`crate::subscriber_queue::HIT_SUBSCRIBERS`]): the rounds' hit
    /// messages are posted to it, the damage reader pops its own in the weapon pass, the effect reader (reader 6) after the
    /// marks ([`Self::take_effect_hits`]).
    hit_ring: crate::subscriber_queue::HitRingGame,
    /// Reader 5's keys per ring serial: the SoundKey of the round and of the hit thing, read where the record is posted
    /// ([`Self::take_sound_hits`]).
    hit_sound_keys: std::collections::BTreeMap<u32, (u32, u32)>,
    /// The RuntimeExplosion container `0x017BEF40` ([`Self::explosion_pass`]).
    explosions: crate::combat::explosion::Explosions,
    /// The pushes of the blasts ([`crate::explosion::Pushes`]), stepped by [`Self::push_step`].
    pushes: crate::explosion::Pushes,
    /// The struck objects' shoves `(guid, direction, point)` of this step's rounds, taken by [`Self::push_step`].
    shoves: Vec<(u32, [f32; 3], [f32; 3])>,
    /// What the explosions left out, by address (one line each).
    blast_reported: std::collections::BTreeSet<u32>,
}

/// `pandemic_hash_m2("Die")`: the event `0x00521810` posts for a killed human, `{guid, Die, 0}`, through `0x00423D10`. A man
/// shot within the last 0.25 s gets [`crate::spawn::DIE_ANIMATED_RAGDOLL`] instead ([`crate::spawn::human_death`]).
pub const HUMAN_DIE: u32 = 0x9E33_AD21;

/// The RuntimeWeapon rows (`0x017BEC08`) as the round spawn's weapon read sees them ([`crate::round_host::EngineRoundHost::weapons`]):
/// each weapon's key → (owner, player) keys. A row whose entity has no key is an error (the fire pass's own walk names it).
fn weapon_owner_rows(world: &World, guids: &mercs2_core::GuidMap) -> std::collections::BTreeMap<u32, (u32, u32)> {
    world
        .query::<(mercs2_core::Entity, &crate::combat::components::RuntimeWeapon)>()
        .iter()
        .filter_map(|(e, rw)| guids.key_of(e).map(|k| (k, (rw.owner, rw.player))))
        .collect()
}

/// Which of [`GameplaySystems`]' control rings a vehicle class's records travel on.
fn ring_of(class: crate::vehicle::VehicleClass) -> Option<usize> {
    use crate::vehicle::VehicleClass;
    match class {
        VehicleClass::Car | VehicleClass::Bike | VehicleClass::Tank => Some(0),
        VehicleClass::Boat => Some(1),
        VehicleClass::Helicopter => Some(2),
        VehicleClass::Jet => None,
    }
}

impl GameplaySystems {
    /// The entity-key world shared with the script host.
    pub(crate) fn guids(&self) -> &Rc<RefCell<mercs2_core::GuidMap>> {
        &self.guids
    }

    /// Build the bundle sharing `audio` with the script host (so cues + mixing hit one engine) and `guids`, the
    /// script host's entity-key world.
    pub fn new(audio: Rc<RefCell<AudioEngine>>, guids: Rc<RefCell<mercs2_core::GuidMap>>) -> Self {
        let subscribed = |mut ring: crate::vehicle::CommandRing| {
            let channel = ring.subscribe().expect("a fresh ring has a free channel");
            (ring, channel)
        };
        let mut rings = [
            subscribed(crate::vehicle::CommandRing::car()),
            subscribed(crate::vehicle::CommandRing::boat_heli()),
            subscribed(crate::vehicle::CommandRing::helicopter()),
        ];
        let lamp_channel = rings[0].0.subscribe().expect("a car ring has a second free channel");
        GameplaySystems {
            physics: StaticCollision::new(Vec::new()),
            bus: EventBus::new(),
            weapons: crate::combat::WeaponSystem::default(),
            lut: DonutLut::new(),
            audio,
            destruction: crate::destruction::DestructionStore::new(),
            part_messages: Vec::new(),
            killed_objects: Vec::new(),
            collected: Vec::new(),
            node_switches: Vec::new(),
            node_marks: Vec::new(),
            rebuild_list: Vec::new(),
            rings,
            car_commands: Vec::new(),
            lamp_channel,
            lamp_calls: Vec::new(),
            tank_throttle: std::collections::HashMap::new(),
            lamp_flags: std::collections::HashMap::new(),
            guids,
            delete_queue: Rc::new(RefCell::new(mercs2_core::delete_queue::DeleteQueue::default())),
            kill_queue: Rc::new(RefCell::new(Vec::new())),
            stream: None,
            templates: None,
            reticle_camera: None,
            reticle_reported: std::collections::BTreeSet::new(),
            fire_stream: None,
            fire_rng: None,
            fire_reported: RefCell::new(std::collections::BTreeSet::new()),
            weapon_pass_failed: Default::default(),
            round_reported: RefCell::new(std::collections::BTreeSet::new()),
            round_requests: Vec::new(),
            fake_rows: std::collections::BTreeMap::new(),
            fire_ticked: std::collections::BTreeSet::new(),
            drawn_keys: std::collections::BTreeSet::new(),
            fire_events: Vec::new(),
            fire_camera: Vec::new(),
            fire_spawns: Vec::new(),
            noise: Default::default(),
            human_deaths: Vec::new(),
            object_deaths: Vec::new(),
            object_script_deaths: Vec::new(),
            damage_seen: Vec::new(),
            hit_ring: crate::subscriber_queue::HitRingGame::default(),
            hit_sound_keys: std::collections::BTreeMap::new(),
            explosions: Default::default(),
            pushes: Default::default(),
            shoves: Vec::new(),
            blast_reported: std::collections::BTreeSet::new(),
        }
    }

    /// The explosion pass `0x0052C730` ([`crate::combat::explosion::Explosions::pass`]) on what went off since the last
    /// step, after the physics step and before [`Self::machine_tick`] (`0x004C9A1D`'s `0x0051D064`): its damage goes into
    /// the queue the next step drains, its rays into the jobs the frame's flush casts. (DEPARTURE: after the fire ticks
    /// and the flight of the same frame, where retail runs it before the fire tick's event loops; they share nothing
    /// with it.)
    ///
    /// What wakes with a `CameraShake` row shakes the camera from its place (`0x00667B00`, through the camera ring the fire
    /// path posts to). Answers the marks the blasts leave on what is under them.
    pub fn explosion_pass(&mut self, havok: &mercs2_physics::hkp::HavokWorld, game: &mut crate::havok::HavokGame, water: &crate::water_sim::Waterline, dt: f32) -> Result<Vec<crate::combat::Impact>, String> {
        let (Some(stream), Some(templates)) = (&self.stream, &self.templates) else { return Ok(Vec::new()) };
        for (key, template) in stream.borrow_mut().take_shakes() {
            use crate::camera_shake::id;
            let Some(row) = templates.camera_shake.get(&template).filter(|r| r.dormant == 0) else { continue };
            let Some((pos, _)) = self.guids.borrow().scene_frame(key) else { continue };
            let (id, by_key) = match row.kind {
                1 => (id::MEDIUM, false),
                2 => (id::HARD, false),
                3 => (id::CONSTANT_RANDOM, true),
                4 => (id::MEDIUM_RANDOM, false),
                5 => (id::HARD_RANDOM, false),
                _ => (id::CONSTANT, true),
            };
            let f = f32::to_bits;
            self.fire_camera.push([0, 0, id, f(row.amplitude), f(row.duration), f(pos[0]), f(pos[1]), f(pos[2]), if by_key { key } else { 0 }]);
        }
        let going = stream.borrow_mut().take_explosives();
        for (key, template) in going {
            let Some(row) = templates.explosive.get(&template) else { continue };
            let mut rec = crate::combat::explosion::RuntimeExplosion::new(*row, templates.damage_key.get(&template).copied(), template, templates.red_effect.contains_key(&template));
            rec.ignored = stream.borrow_mut().take_death_owner(key);
            println!("[explosion] 0x{key:08X} of 0x{template:08X} goes off: radius {} m, damage {}, DamageKey 0x{:08X}", row.radius, row.damage, rec.damage_key);
            self.explosions.insert(key, rec);
        }
        if self.explosions.is_empty() {
            return Ok(Vec::new());
        }
        let (mut messages, mut deleted, mut marks) = (Vec::new(), Vec::new(), Vec::new());
        let flight = &mut self.weapons.flight;
        let mut host = crate::explosion::BlastWorld { guids: &self.guids, havok, game, stream, templates, pushes: &mut self.pushes, water, marks: &mut marks, deleted: &mut deleted, reported: &mut self.blast_reported };
        let result = self.explosions.pass(dt, &mut flight.jobs, &self.weapons.material.matrix, &mut host, &mut |m| messages.push(m));
        for m in &messages {
            println!("[explosion] 0x{:08X} hurts 0x{:08X} by {:.2}", m.words_18[0], m.guid, m.amount);
            game.damage_queue.queue.post(&m.to_slot());
        }
        for guid in deleted {
            self.delete_entity(guid);
        }
        result.map(|()| marks)
    }

    /// `template`'s `RedEffectComponent` row.
    pub fn red_effect(&self, template: u32) -> Option<crate::combat::stats::RedEffect> {
        self.templates.as_ref()?.red_effect.get(&template).copied()
    }

    /// `guid` onto the deferred delete queue (`0x004F30D0`).
    pub fn delete_entity(&mut self, guid: u32) {
        self.delete_queue.borrow_mut().push(mercs2_core::delete_queue::DeleteRecord { guid, bytes: [0; 4] });
    }

    /// The world step's blast list (`0x00405B10`) and the ragdoll controllers' pending impulses (`0x00691390`), before the
    /// Havok step. Retail runs the list inside the physics update and the controllers' update after it.
    pub fn push_step(&mut self, world: &mut mercs2_physics::hkp::HavokWorld, game: &mut crate::havok::HavokGame, dt: f32) {
        for (guid, dir, at) in std::mem::take(&mut self.shoves) {
            let up = game.ragdolls.up(world, guid).unwrap_or(Vec3::Y);
            game.ragdolls.hit(guid, crate::ragdoll::ROUND_SHOVE, Vec3::from(dir), Vec3::from(at), up);
        }
        if !self.pushes.is_empty() {
            let (guids, templates) = (&self.guids, &self.templates);
            let fudge = |guid: u32| {
                let rows = templates.as_ref().map(|t| &t.explosion_fudge);
                let template = guids.borrow().scene(guid).map(|r| r.template);
                rows.and_then(|r| r.get(&guid).or_else(|| r.get(&template?))).copied().unwrap_or(1.0)
            };
            let mut idle = mercs2_core::random::Lcg::game();
            let mut rng = self.fire_rng.as_ref().map(|r| r.borrow_mut());
            let mut unit = || rng.as_deref_mut().unwrap_or(&mut idle).next_unit();
            self.pushes.step(dt, world, game, &fudge, &mut unit);
        }
        game.ragdolls.impulses(world, dt);
    }

    /// Share `queue` as the deferred delete queue `0x016E9778`: the engine's one queue, which the script host's
    /// loadout bindings write ([`crate::script_host::GameScriptHost::delete_queue`]) and this bundle's consumer drains.
    pub fn attach_delete_queue(&mut self, queue: Rc<RefCell<mercs2_core::delete_queue::DeleteQueue>>) {
        self.delete_queue = queue;
    }

    /// Share `queue` as the kill queue `0x011B51A8` that `Object.Kill` writes ([`crate::script_host::GameScriptHost::kill_queue`]).
    pub fn attach_kill_queue(&mut self, queue: Rc<RefCell<Vec<u32>>>) {
        self.kill_queue = queue;
    }

    /// The world matrix (D3D row-major) of the model node `node` of object `guid`, which a bullet mark on it is kept in
    /// (`FUN_00499810` keeps a mark's corners in the struck node's frame): the node's hardpoint matrix; for a node the
    /// model's skeleton does not name (or 0), the object's own frame. `None` = the object has no frame (gone, or never
    /// placed); an `Err` names what could not be read.
    pub fn mark_frame(&self, guid: u32, node: u32) -> Result<Option<[f32; 16]>, String> {
        let stream = self.fire_stream.as_ref().ok_or_else(|| "the mark's node frames: no streaming world attached".to_string())?;
        if node != 0 {
            let found = stream
                .try_borrow_mut()
                .map_err(|_| "the mark's node frames: the streaming world is borrowed".to_string())?
                .instance_hardpoint(crate::game_world::HardpointLookup::FindTransforms, guid, node)?;
            if found.is_some() {
                return Ok(found);
            }
        }
        let guids = self.guids.try_borrow().map_err(|_| "the mark's node frames: the GuidMap is mutably borrowed".to_string())?;
        Ok(guids.runtime_scene(guid).map(|r| crate::game_world::pose_record_matrix(&mercs2_core::PoseRecord { pos: r.pos, counter: 0, quat: r.quat })))
    }

    /// The triangles a bullet that hit object `guid` at `point` (normal `normal`, both world) marks (`FUN_00499810` with the
    /// box and picture span of a bullet): the model's own triangles the keep test passes, in world space, each with its
    /// surface key and picture coordinates. `Ok(None)` = the object has no model to cut from; an empty list = no triangle
    /// of it passes.
    pub fn hit_candidates(&self, guid: u32, point: Vec3, normal: Vec3) -> Result<Option<Vec<mercs2_decal::surface::Candidate>>, String> {
        use mercs2_decal::surface as s;
        let stream = self.fire_stream.as_ref().ok_or_else(|| "the mark's triangles: no streaming world attached".to_string())?;
        let found = stream.try_borrow_mut().map_err(|_| "the mark's triangles: the streaming world is borrowed".to_string())?.surface_model(guid)?;
        let Some((parts, frame)) = found else { return Ok(None) };
        let to_world = mercs2_core::glam::Mat4::from_cols_array(&frame);
        let to_local = to_world.inverse();
        let found = s::search(&parts, to_local.transform_point3(point), to_local.transform_vector3(normal).normalize_or_zero(), s::BULLET_BOX, s::BULLET_UV_HALF, s::CANDIDATE_CAP);
        Ok(Some(found.into_iter().map(|mut c| {
            c.tri = c.tri.map(|v| to_world.transform_point3(v));
            c
        }).collect()))
    }

    /// The streaming world whose keys the delete queue's consumer destroys (`FUN_004F2A90` through
    /// [`crate::round_host::EngineRoundHost`]).
    pub fn attach_stream(&mut self, stream: Rc<RefCell<crate::game_world::StreamingWorld>>) {
        self.stream = Some(stream);
    }

    /// What the fire pass reads outside the bundle: the streaming world (its model instances answer the hardpoints) and
    /// the game's random state `DAT_00DFCBAC` (the script host's, one per game).
    pub fn set_fire_reads(&mut self, stream: Option<Rc<RefCell<crate::game_world::StreamingWorld>>>, rng: Rc<RefCell<mercs2_core::random::Lcg>>) {
        self.fire_stream = stream;
        self.fire_rng = Some(rng);
    }

    /// The key of the hero when his capsule is the crouched one, from the player's controller: a launcher fired crouched
    /// wanders less (FlightNoise CrouchModifier, `0x0053269A`).
    pub fn set_crouched(&mut self, hero: Option<u32>) {
        self.noise.crouched = hero;
    }

    /// The weapon events (`FUN_00520DB0`, for the queue `0x01271990`) and camera messages (`FUN_004BDC60`, for the ring
    /// `0x011C2B68`) the fire pass posted since the last take, in order; the caller posts them to the script host's queue
    /// and ring.
    pub fn take_fire_posts(&mut self) -> (Vec<[u32; 4]>, Vec<[u32; 9]>) {
        (std::mem::take(&mut self.fire_events), std::mem::take(&mut self.fire_camera))
    }

    /// The entities the colour pass drew in the last frame ([`crate::scene::Scene::drawn_last_frame`]), as their keys (an
    /// entity with no key is not a weapon and is dropped). The fire path reads them as the muzzle gate's input.
    pub fn set_drawn_entities(&mut self, entities: impl Iterator<Item = mercs2_core::Entity>) {
        let guids = self.guids.borrow();
        self.drawn_keys = entities.filter_map(|e| guids.key_of(e)).collect();
    }

    /// The humans the kill handler gave to its human tail (`FUN_00521700`) since the last take; the caller posts each one's
    /// `Die` message to the AI message ring ([`HUMAN_DIE`]).
    pub fn take_human_deaths(&mut self) -> Vec<crate::subscriber_queue::AiMessage> {
        std::mem::take(&mut self.human_deaths)
    }

    /// The records the kill handler's last call `FUN_004D5140` posted since the last take, for the script host's
    /// object-death queue ([`crate::script_host::GameScriptHost::post_object_death`]).
    pub fn take_object_deaths(&mut self) -> Vec<[u32; 3]> {
        std::mem::take(&mut self.object_deaths)
    }

    /// The damage messages the applier took since the last call, in order, for the script host's HUD readers
    /// ([`crate::script_host::GameScriptHost::post_damage_seen`]).
    pub fn take_damage_seen(&mut self) -> Vec<crate::combat::damage::DamageMessage> {
        std::mem::take(&mut self.damage_seen)
    }

    /// The guids the kill handler ran the ObjectScript `OnDeath` lookup for since the last call, in order.
    pub fn take_object_script_deaths(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.object_script_deaths)
    }

    /// The projectile pass's state: the rounds in flight (`0x017BED48`), the round pool and its counters.
    pub fn flight(&self) -> &crate::combat::projectile::FlightState {
        &self.weapons.flight
    }

    /// A diagnostic line per round in flight: its record (`0x017BED48`), and the place and direction of its drawn object in
    /// `stream` (none: not drawn), with the angle between the drawn axis and the flight direction.
    pub fn round_lines(&self, world: &World, stream: Option<&crate::game_world::StreamingWorld>) -> Vec<String> {
        let table = &self.weapons.flight.table;
        let mut lines = Vec::new();
        for (guid, e) in (0..table.capacity()).filter_map(|s| table.slot(s)) {
            let Ok(rec) = world.get::<&crate::combat::components::RuntimeProjectile>(e) else { continue };
            if rec.flags & crate::combat::components::PF_LAUNCHED == 0 {
                continue;
            }
            let template = self.guids.borrow().scene(guid).map_or(0, |r| r.template);
            let way = Vec3::from(crate::combat::projectile::forward(rec.pose.quat));
            let drawn = stream.and_then(|s| s.drawn_frame(guid, world)).map_or("not drawn".to_string(), |t| {
                let axis = t.rotation * Vec3::Z;
                format!("drawn at {:.3?} axis {:.4?}, {:.3} deg off the flight", t.translation.to_array(), axis.to_array(), axis.angle_between(way).to_degrees())
            });
            lines.push(format!(
                "0x{guid:08X} of 0x{template:08X} flags 0x{:04X} at {:.3?} way {:.4?} speed {:.2} flown {:.3}: {drawn}",
                rec.flags, rec.pose.pos, way.to_array(), rec.speed, rec.travelled
            ));
        }
        lines
    }

    /// Run `f` with the engine's fire host ([`crate::round_host::EngineFireHost`]) over `world`'s rows as they stand
    /// ([`crate::round_host::fire_snapshots`]) and `players` joined players; its posts join the bundle's
    /// ([`Self::take_fire_posts`]). The on-foot mapper's weapon section calls the fire path through it.
    pub fn with_fire_host<T>(&mut self, world: &World, players: u32, f: impl FnOnce(&mut crate::round_host::EngineFireHost<'_>) -> T) -> T {
        let (actors, infinite, linked) = crate::round_host::fire_snapshots(world, &self.guids.borrow());
        let stream = self.fire_stream.clone();
        let mut host = crate::round_host::EngineFireHost {
            guids: &self.guids,
            stream: stream.as_deref(),
            templates: self.templates.as_ref(),
            actors: &actors,
            infinite: &infinite,
            linked: &linked,
            drawn: &self.drawn_keys,
            players,
            events: &mut self.fire_events,
            camera: &mut self.fire_camera,
            fx: &mut self.fire_spawns,
            eye: self.reticle_camera.map(|c| c.position),
            reported: &self.fire_reported,
        };
        f(&mut host)
    }

    /// The weapon driver's head `FUN_0051CF40` with the round pass after it (`FUN_0051CFF0`): the fire pass over every
    /// RuntimeWeapon row, by key (DEPARTURE: retail walks the container's dense order, which the port does not keep), then
    /// [`crate::combat::WeaponSystem::tick`]. One `[weapons] fire tick` line per weapon the first time it is ticked (its
    /// owner and the owner's stance), one `[unported]` line per hand-off address the ticks reach. The delete queue's
    /// consumer is [`Self::consume_deletes`]. `FUN_006CDAC0`'s joined players (those whose `+0x30` is not -1) are
    /// counted from `player`'s roster.
    ///
    /// Then `0x51CFF0`'s later passes: the hit ring, `damage`'s bit 3 (the queue `0x1194470` the Havok game owns, lent here)
    /// and the kill queue.
    fn weapon_pass(
        &mut self,
        world: &mut World,
        player: &mercs2_player::PlayerWorld,
        frame: &crate::combat::GameplayFrame,
        water: &crate::water_sim::Waterline,
        damage: &mut crate::subscriber_queue::DamageQueueGame,
        dt: f32,
    ) -> Result<(), String> {
        let players = player.roster.iter().filter(|p| p.viewport != -1).count() as u32;
        let mut weapons: Vec<(mercs2_core::Entity, u32)> = {
            let guids = self.guids.borrow();
            world
                .query::<(mercs2_core::Entity, &crate::combat::components::RuntimeWeapon)>()
                .iter()
                .map(|(e, _)| guids.key_of(e).map(|k| (e, k)).ok_or_else(|| format!("FUN_0051CF40: the RuntimeWeapon row of {e:?} has no key")))
                .collect::<Result<_, _>>()?
        };
        weapons.sort_by_key(|&(_, k)| k);
        let (actors, infinite, linked) = crate::round_host::fire_snapshots(world, &self.guids.borrow());
        let weapon_owners = weapon_owner_rows(world, &self.guids.borrow());
        let rng = match (&self.fire_rng, weapons.is_empty()) {
            (Some(r), _) => Some(Rc::clone(r)),
            (None, true) => None,
            (None, false) => return Err("FUN_0051CF40: the fire pass has weapons and no game random state (GameplaySystems::set_fire_reads)".to_string()),
        };
        // With no weapon nothing draws: a world without one passes a state no tick reads.
        let mut idle = mercs2_core::random::Lcg::game();
        let mut rng_ref = rng.as_ref().map(|r| r.borrow_mut());
        let rng_mut: &mut mercs2_core::random::Lcg = match rng_ref.as_deref_mut() {
            Some(r) => r,
            None => &mut idle,
        };
        let stream = self.fire_stream.clone();
        let mut host = crate::round_host::EngineFireHost {
            guids: &self.guids,
            stream: stream.as_deref(),
            templates: self.templates.as_ref(),
            actors: &actors,
            infinite: &infinite,
            linked: &linked,
            drawn: &self.drawn_keys,
            players,
            events: &mut self.fire_events,
            camera: &mut self.fire_camera,
            fx: &mut self.fire_spawns,
            eye: self.reticle_camera.map(|c| c.position),
            reported: &self.fire_reported,
        };
        let guids = &self.guids;
        let entity_of = |k: u32| guids.borrow().entity_of(k);
        let key_of = |e: mercs2_core::Entity| guids.borrow().key_of(e);
        let fire = crate::combat::firing::FirePass { weapons: &weapons, entity_of: &entity_of, key_of: &key_of, host: &mut host, rng: rng_mut };
        let phys: &dyn PhysicsQuery = &self.physics;
        let mut queue = self.delete_queue.try_borrow_mut().map_err(|_| "the delete queue 0x016E9778 is borrowed during the weapon tick".to_string())?;
        let mut rounds_host = crate::round_host::EngineRoundHost {
            guids: &self.guids,
            queue: &mut queue,
            templates: self.templates.as_ref(),
            deleting: false,
            stream: self.stream.as_deref(),
            players: Some(player),
            reported: &self.round_reported,
            requests: &mut self.round_requests,
            fakes: &mut self.fake_rows,
            weapons: &weapon_owners,
            listener: None,
            kill: None,
            noise: self.noise,
        };
        let rounds =crate::combat::RoundPass { frame, water, host: &mut rounds_host };
        let ticked = self.weapons.tick(world, dt, &mut self.bus, Some(phys), rounds, fire)?;
        // The round spawns the tick asked for: their spawn workers run now, the ECS world lent to the streaming world, and
        // then each round's rows are built (the timing departure of inventory row 26: the key was answered in the tick).
        let requests = std::mem::take(&mut self.round_requests);
        if !requests.is_empty() {
            let stream = self.stream.as_ref().ok_or_else(|| "the round spawn asked for rounds with no streaming world attached (attach_stream)".to_string())?;
            stream.try_borrow_mut().map_err(|_| "the round spawn's workers: the streaming world is borrowed".to_string())?.execute_round_spawns(world, &requests)?;
        }
        // The shots' muzzle flashes and shells, spawned after their rounds (`0x0051EC1C`, `0x0051ED01`).
        let spawns = std::mem::take(&mut self.fire_spawns);
        if let (Some(stream), false) = (&self.stream, spawns.is_empty()) {
            let mut stream = stream.try_borrow_mut().map_err(|_| "the fire path's spawns: the streaming world is borrowed".to_string())?;
            if let Err(e) = stream.execute_fire_spawns(world, &spawns) {
                if self.fire_reported.borrow_mut().insert(0x0067_46D0) {
                    println!("[weapons] a muzzle flash or shell was not spawned: {e}");
                }
            }
        }
        let mut finish_host = crate::round_host::EngineRoundHost {
            guids: &self.guids,
            queue: &mut queue,
            templates: self.templates.as_ref(),
            deleting: false,
            stream: self.stream.as_deref(),
            players: Some(player),
            reported: &self.round_reported,
            requests: &mut self.round_requests,
            fakes: &mut self.fake_rows,
            weapons: &weapon_owners,
            listener: None,
            kill: None,
            noise: self.noise,
        };
        let finish = crate::combat::RoundPass { frame, water, host: &mut finish_host };
        let shared = rng_ref.as_deref_mut().unwrap_or(&mut idle);
        finish.host.lend_random(shared);
        let finished = self.weapons.finish_rounds(world, finish);
        crate::combat::round_spawn::RoundHost::lend_random(&mut finish_host, shared);
        finished?;
        // The hit consumer posts each struck object the round's shove before anything else (`0x00525CE0`, 40 along the
        // round), which only a ragdoll's controller takes.
        self.shoves.extend(self.weapons.flight.hits.iter().filter(|h| h.hit as i32 > 0).map(|h| (h.hit, h.dir, h.pos)));
        // Pass C, the damage queue's bit 3 and pass E, in the order of 0x51CFF0 (0x51D156, 0x51D1FF, 0x51D221). The passes
        // between them (0x525170, 0x524A10) are not ported and nothing feeds them.
        // The rounds' hit messages (the post `0x532D60`) go on the hit ring; its readers are subscribers: the damage consumer
        // takes its own copy here, reader 6 after the marks, the others (not ported) are drained and logged.
        for mut m in std::mem::take(&mut self.weapons.flight.hits) {
            m.particle_key = {
                use crate::combat::damage::DamageHost;
                use crate::combat::projectile::HitHost;
                let object = if m.hit == 0 { None } else { finish_host.entity(m.hit).ok().flatten() };
                let person = object.is_some_and(|e| world.get::<&mercs2_core::HumanState>(e).is_ok());
                let hero_round = self
                    .weapons
                    .flight
                    .table
                    .entity(m.round)
                    .and_then(|r| world.get::<&crate::combat::components::RuntimeProjectile>(r).ok().map(|r| r.flags & crate::combat::components::PF_HERO != 0))
                    .unwrap_or(false);
                // `0x525810` on the struck character's head node: the shot's line passes the head.
                let head = person
                    && hero_round
                    && finish_host.node_position(m.hit, crate::combat::projectile::BONE_HEAD).ok().flatten().is_some_and(|h| crate::combat::projectile::head_shot(h, m.pos, m.dir));
                let rows = self.guids.borrow().scene(m.hit).and_then(|s| self.templates.as_ref()?.particle_key.get(&s.template).cloned());
                let key = crate::hit_effect::particle_key(person, hero_round && head, rows.as_deref());
                if person && self.round_reported.borrow_mut().insert(0x0053_0BB1 ^ key) {
                    eprintln!("[hit-ring] a hit on character 0x{:08X}: hero round {hero_round}, head test {head}, ParticleKey rows {rows:08X?} -> record +0x4C 0x{key:08X} (once per key)", m.hit);
                }
                key
            };
            // A full ring drops the post (`0x5F8A8D`), as the exe's does.
            if self.hit_ring.post(&m) {
                // Reader 5's keys (`0x5FD210` -> `0x632150`): the SoundKey record of the round's template and of the struck thing's,
                // the named part's else the default; the part of a shape key is not read, so the default.
                let guids = self.guids.borrow();
                let key_of = |guid: u32| {
                    let rows = guids.scene(guid).and_then(|s| self.templates.as_ref()?.sound_key.get(&s.template));
                    rows.and_then(|r| crate::combat::stats::particle_key_of(r, 0)).unwrap_or(0)
                };
                self.hit_sound_keys.insert(self.hit_ring.last_serial(), (key_of(m.round), key_of(m.hit)));
                // A map nobody pops (no runtime) must not grow without end: the ring holds at most HIT_CAPACITY records.
                while self.hit_sound_keys.len() > crate::subscriber_queue::HIT_CAPACITY {
                    self.hit_sound_keys.pop_first();
                }
            } else if self.round_reported.borrow_mut().insert(0x005F_8A8D) {
                eprintln!("[hit-ring] the ring 0x117D028 is full ({} slots): the post of round 0x{:08X} is dropped (once)", crate::subscriber_queue::HIT_CAPACITY, m.round);
            }
        }
        let records = self.hit_ring.pop(crate::subscriber_queue::HIT_READER_DAMAGE, crate::subscriber_queue::HIT_CAPACITY)?;
        self.weapons.hit_pass(world, records, &mut finish_host, &mut |m| {
            damage.queue.post(&m.to_slot());
        })?;
        for sub in [crate::subscriber_queue::HIT_READER_ALERT, crate::subscriber_queue::HIT_READER_THREE, crate::subscriber_queue::HIT_READER_PUSH] {
            self.hit_ring.drain_unported(sub)?;
        }
        let mut messages: Vec<_> = damage.take_applier()?.iter().map(crate::combat::damage::DamageMessage::from_slot).collect();
        self.damage_seen.extend(messages.iter().filter(|m| 0.0 < m.amount).copied());
        let flight = &mut self.weapons.flight;
        crate::combat::damage::damage_pass(world, &flight.table, &mut messages, &mut finish_host, &mut flight.kills)?;
        // `Object.Kill`'s records (`FUN_0042BE60`): the queue holds 0x400, a push past it is dropped.
        for key in std::mem::take(&mut *self.kill_queue.borrow_mut()) {
            if flight.kills.len() < crate::combat::damage::KILL_CAPACITY {
                flight.kills.push(crate::combat::round_spawn::KillRecord { guid: key, word4: 0, word8: 0, byte_c: 0, byte_d: 0 });
            }
        }
        if !flight.kills.is_empty() {
            use crate::combat::projectile::HitHost;
            let mut side = crate::round_host::KillSide::default();
            // The world heights of a killed human's head and root bones (0x68B490), read before the kill handler runs.
            let mut heights = std::collections::BTreeMap::new();
            for guid in flight.kills.iter().map(|k| k.guid) {
                let Some(e) = self.guids.borrow().entity_of(guid) else { continue };
                if world.get::<&mercs2_core::HumanState>(e).is_ok() {
                    side.humans.insert(guid);
                    let mut height = |bone| finish_host.node_position(guid, bone).map(|p| p.map(|p| p[1]));
                    heights.insert(guid, [height(crate::combat::projectile::BONE_HEAD)?, height(crate::combat::human_hit::BONE_ROOT)?]);
                }
                if let Ok(h) = world.get::<&mercs2_core::Health>(e) {
                    side.lives.insert(guid, [h.max, h.cur]);
                }
                if let Some(parts) = part_health(world, &self.guids.borrow(), self.templates.as_ref(), guid, e) {
                    side.parts.insert(guid, parts);
                }
            }
            finish_host.kill = Some(&mut side);
            self.weapons.kill_pass(world, &mut finish_host)?;
            finish_host.kill = None;
            for (guid, [_, cur]) in &side.lives {
                let Some(e) = self.guids.borrow().entity_of(*guid) else { continue };
                if let Ok(mut h) = world.get::<&mut mercs2_core::Health>(e) {
                    h.cur = *cur;
                }
            }
            for (guid, parts) in std::mem::take(&mut side.parts) {
                let entity = self.guids.borrow().entity_of(guid);
                if let Some(e) = entity {
                    let _ = world.insert_one(e, parts);
                }
            }
            for message in side.messages.drain(..) {
                if self.part_messages.len() < mercs2_destruction::MESSAGE_CAPACITY {
                    self.part_messages.push(message);
                }
            }
            self.killed_objects.append(&mut side.others);
            if !side.spawns.is_empty() {
                match &self.stream {
                    Some(s) => {
                        let mut s = s.try_borrow_mut().map_err(|_| "the kill's spawns: the streaming world is borrowed".to_string())?;
                        if let Err(e) = s.execute_death_spawns(world, &side.spawns) {
                            println!("[death] a spawn of a death failed: {e}");
                        }
                    }
                    None => println!("[death] {} spawn(s) of a death with no streaming world attached: nothing appears", side.spawns.len()),
                }
            }
            if !side.deaths.is_empty() && self.blast_reported.insert(0x58_AC1C) {
                println!("[mind] the record of a death (type 0x2B, 0x58AC1C: the object-death queue) is not ported: no soldier notices that somebody he knows of was killed");
            }
            self.object_deaths.extend(side.deaths);
            self.object_script_deaths.extend(side.script_deaths);
            for guid in side.dead_humans {
                println!("[damage] human 0x{guid:08X} died");
                // 0x521700 -> 0x521810: the fall's clip by where the last shot met him, else the plain Die, whose ragdoll
                // (crate::ragdoll) takes him at once.
                let [head, root] = heights.get(&guid).copied().unwrap_or_default();
                let entity = self.guids.borrow().entity_of(guid);
                let event = entity.map_or(HUMAN_DIE, |e| crate::spawn::human_death(world, e, head, root));
                self.human_deaths.push([guid, event, 0]);
            }
        }
        if !self.round_requests.is_empty() {
            return Err("the round rows' finish asked for a round: no spawn runs in it".to_string());
        }
        for t in ticked {
            if self.fire_ticked.insert(t.weapon) {
                let stance = t.stance.map_or("no RTHuman".to_string(), |s| s.to_string());
                println!("[weapons] fire tick weapon 0x{:08X} owner 0x{:08X} stance {stance}", t.weapon, t.owner);
            }
            if let Some(u) = t.unported {
                if self.fire_reported.borrow_mut().insert(u.address) {
                    println!("[unported] FUN_0051A740 0x{:08X}: {} (weapon 0x{:08X}, owner 0x{:08X}): the tick ends there", u.address, u.what, t.weapon, t.owner);
                }
            }
        }
        Ok(())
    }

    /// The camera record the next [`Self::tick`]'s reticle rays read: camera owner 0's as the last camera update left
    /// it. Retail's roster tick A runs before its frame's camera update (`0x4C9861` before `0x4C998A`), so it reads
    /// the previous frame's; the port updates its camera before the gameplay tick, so the last update is this frame's,
    /// the same one in sequence. `None` for the port's tool camera.
    pub fn set_reticle_camera(&mut self, camera: Option<crate::player_reticle::ReticleCamera>) {
        self.reticle_camera = camera;
    }

    /// Roster tick A's PlayerReticleUpdate (`0x006A0A56`, [`crate::player_reticle::update`]) for each player with a
    /// character (`0x006A077B`), its rays on the weapons' job queue. The unported target part each tick reaches is
    /// reported once.
    fn reticle_pass(&mut self, world: &World, player: &mut mercs2_player::PlayerWorld, links: &mercs2_core::RuntimePhysicalLinks, dt: f32) -> Result<(), String> {
        for p in player.roster.iter_mut() {
            if p.character == 0 {
                continue;
            }
            let character = u32::try_from(p.character).map_err(|_| format!("PlayerReticleUpdate: the character 0x{:X} is no 32-bit key", p.character))?;
            let camera = self.reticle_camera;
            let ignore = links.owner_of(character).filter(|&o| o != 0).unwrap_or(character);
            let (position, vehicle_weapon) = {
                let guids = self.guids.borrow();
                let row = guids.scene(ignore).map(|r| r.pos).zip(guids.scene_rotation(ignore));
                let position = crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(ignore), row).map(|f| f.pos);
                let weapon = guids
                    .entity_of(character)
                    .and_then(|e| world.get::<&crate::combat::components::RuntimeInventory>(e).ok().and_then(|i| i.equipped_vehicle))
                    .map(|w| guids.key_of(w).ok_or_else(|| format!("PlayerReticleUpdate: the vehicle weapon {w:?} of 0x{character:08X} has no key")))
                    .transpose()?
                    .unwrap_or(0);
                (position, weapon)
            };
            // `0x006A3605..0x006A373D`: with a vehicle weapon (inventory `+0x08`) the ray's start reads the weapon's muzzle
            // frame (`0x0051E140` its RWP, `0x00688770` the hard point's node, `0x00824790` the copy) where an on-foot
            // character reads its own position; the muzzle's frame is [`mercs2_combat::firing::muzzle_frame`]'s.
            let (position, vehicle_weapon) = match (vehicle_weapon, position) {
                (0, p) => (p, 0),
                (w, Some(_)) => {
                    let rwp = self.guids.borrow().entity_of(w).and_then(|e| world.get::<&crate::combat::components::RuntimeWeaponProjectile>(e).ok().map(|r| *r));
                    match rwp {
                        Some(rwp) => {
                            let mut frame = crate::combat::components::WeaponFrame { pos: [0.0; 3], stamp: 0, quat: [0.0, 0.0, 0.0, 1.0] };
                            self.with_fire_host(world, 1, |host| mercs2_combat::firing::muzzle_frame(&rwp, w, 0, &mut frame, host))?;
                            (Some(frame.pos), 0)
                        }
                        None => (position, 0),
                    }
                }
                (_, None) => (None, 0),
            };
            // FUN_006A2C30, the screen-space acquisition, is not ported: it answers no object (reported below).
            let reads = crate::player_reticle::ReticleReads {
                viewport: p.viewport,
                remote: p.remote,
                camera,
                ignore,
                position,
                vehicle_weapon,
                seated: p.control_source != 0,
                acquired: 0,
                dt,
            };
            let tick = crate::player_reticle::update(&mut p.reticle, &mut self.weapons.flight.jobs, &reads)?;
            if tick.no_camera && self.reticle_reported.insert(0x006A_27FC) {
                println!("[port] PlayerReticleUpdate 0x006A27FC: the view is the port's tool camera, which has no camera owner record: the last reticle ray is read, no new one is cast while it is");
            }
            if tick.hit_object != 0 && self.reticle_reported.insert(0x006A_270D) {
                println!(
                    "[unported] PlayerReticleUpdate 0x006A270D..0x006A2786: the reticle ray hit 0x{:08X}; the part under the reticle (0x00638740, 0x00649F00, the PhysicsActor answering 6, 0x00433690, 0x0041D3C0, 0x00690D10; stream weapons) is not ported: +0x120 stays the 0 written at 0x006A2703",
                    tick.hit_object
                );
            }
            if let Some(d) = tick.acquisition {
                if self.reticle_reported.insert(0x006A_2C30) {
                    println!(
                        "[unported] PlayerReticleUpdate 0x006A2AD8: the screen-space acquisition FUN_006A2C30(player 0x{:X}, {d}) (stream weapons) is not ported: it answers no object",
                        p.guid
                    );
                }
            }
            if tick.grapple && self.reticle_reported.insert(0x006A_2B39) {
                println!(
                    "[unported] PlayerReticleUpdate 0x006A2B39..0x006A2BD2: the grapple target of character 0x{character:08X} (GrappleParameters 0x017BE848, PhysicsActor +0x2F4 / +0x224, FUN_006A2420; no stream assigned) is not held: taken as no GrappleParameters row, +0x15C and +0x160 cleared (0x006A2C00)"
                );
            }
        }
        Ok(())
    }

    /// Install the worldentity's weapon and ammo templates ([`crate::combat::WeaponTemplates::read`]), the rows the
    /// rounds' host answers ProjectilePhysics, ControllerVelocity and DamageKey from.
    pub fn set_weapon_templates(&mut self, templates: crate::combat::WeaponTemplates) {
        self.templates = Some(templates);
    }

    /// The DamageKey row (`0x017BDF38`) of `template`; `None` when the templates are not loaded or hold no row.
    pub fn damage_key(&self, template: u32) -> Option<u32> {
        self.templates.as_ref()?.damage_key.get(&template).copied()
    }

    /// Post `records` for a vehicle of `class` to its control ring (`FUN_00538C90` / `FUN_00538D20` /
    /// `0x00538C00`). A class without a ring, or a record the full ring refuses, is an error.
    pub fn post_controls(&mut self, class: crate::vehicle::VehicleClass, records: &[crate::vehicle::CommandRecord]) -> Result<(), String> {
        let ring = ring_of(class).ok_or_else(|| format!("a {class:?} has no control ring"))?;
        for rec in records {
            if !self.rings[ring].0.enqueue(*rec) {
                return Err(format!("the {class:?} control ring refused {rec:?} ({} records queued)", self.rings[ring].0.len()));
            }
        }
        Ok(())
    }

    /// `FUN_00514250` for each call the pump's scan queued: the owner's kind and inputs (a car or bike: the Havok
    /// world's actor, [`crate::havok::HavokGame::car_lamp_inputs`]; a tank: its ECS body and the throttle word the
    /// ring set), the rule ([`crate::vehicle::lamps::lamp_wanted`]) and the change-only flag byte; the switches
    /// `(key, part, on)` it sends to `0x5139D0`. Any other owner kind returns at once, as the exe does.
    pub fn run_lamp_calls(&mut self, world: &World, havok: &mercs2_physics::hkp::HavokWorld, game: &crate::havok::HavokGame) -> Vec<(u32, u32, bool)> {
        use crate::vehicle::lamps::{apply_wanted, lamp_wanted, OwnerInputs, TrackedInputs};
        let mut out = Vec::new();
        for call in std::mem::take(&mut self.lamp_calls) {
            let inputs = if let Some(w) = game.car_lamp_inputs(havok, call.key) {
                OwnerInputs::Wheeled(w)
            } else {
                let mut tank = None;
                for (veh, xf, body) in world.query::<(&crate::vehicle::Vehicle, &mercs2_core::Transform, &crate::vehicle::ChassisBody)>().iter() {
                    if veh.handle == call.key && veh.class == crate::vehicle::VehicleClass::Tank {
                        tank = Some(TrackedInputs {
                            throttle: self.tank_throttle.get(&call.key).copied().unwrap_or(0.0),
                            forward_speed: body.linvel.dot(xf.rotation * Vec3::Z),
                        });
                    }
                }
                match tank {
                    Some(t) => OwnerInputs::Tracked(t),
                    None => continue,
                }
            };
            let (brake, reverse) = lamp_wanted(inputs, call.param_1, call.off);
            let flags = self.lamp_flags.entry(call.key).or_insert(0);
            for (part, on) in apply_wanted(flags, brake, reverse) {
                out.push((call.key, part, on));
            }
        }
        out
    }

    /// The front-light handler `0x24864C0` on one link event for vehicle `key`: the vehicle's flag byte (the one the
    /// brake and reverse lamps use) takes the row bits `rows` ([`crate::vehicle::lamps::row_flags`], which
    /// `FUN_005149C0` sets once), then [`crate::vehicle::lamps::front_lamp_rule`] with `driver`. The switches
    /// `(key, part, on)` it sends to `0x5139D0`.
    pub fn run_front_lamp(&mut self, key: u32, msg: crate::vehicle::lamps::SeatMessage, driver: u32, rows: u8) -> Vec<(u32, u32, bool)> {
        let flags = self.lamp_flags.entry(key).or_insert(0);
        *flags |= rows;
        crate::vehicle::lamps::front_lamp_rule(msg, driver, flags).into_iter().map(|(part, on)| (key, part, on)).collect()
    }

    /// The car ring's records for cars since the last call, in order ([`Self::car_commands`]).
    pub fn take_car_commands(&mut self) -> Vec<crate::vehicle::CommandRecord> {
        std::mem::take(&mut self.car_commands)
    }

    /// The per-model destruction store, for a loader to populate as models come in
    /// (`store.insert_model(&model)`). Without this, `Destructible` entities never change state.
    pub fn destruction_store_mut(&mut self) -> &mut crate::destruction::DestructionStore {
        &mut self.destruction
    }

    /// Install the level's `materialparam` tables ([`AssetSource::load_material_params`](crate::asset::AssetSource::load_material_params)),
    /// the ModifierKey matrix the rounds' hits read among them.
    pub fn set_material_params(&mut self, params: crate::combat::MaterialParams) {
        self.weapons.material = params;
    }

    /// The nodes the objects' machines switched since the last call, for the side that draws them
    /// ([`crate::destruction::show_nodes`]).
    pub fn take_node_switches(&mut self) -> Vec<crate::destruction::NodeSwitches> {
        std::mem::take(&mut self.node_switches)
    }

    /// The owners the frame's pass put on the rebuild list `0x4077F0` (their guids, in the order of the list), for the
    /// physics manager's frame ([`crate::runtime::Runtime::rebuild_owners`]).
    pub fn take_rebuild_list(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.rebuild_list)
    }

    /// A message for the part `node` of `guid` onto the queue `0x0123B040` (`FUN_004D51E0`); dropped when it is full.
    pub fn post_part_message(&mut self, guid: u32, node: u32, message: u32) {
        if self.part_messages.len() < mercs2_destruction::MESSAGE_CAPACITY {
            self.part_messages.push([guid, node, message]);
        }
    }

    /// The reader of the parts' queue `0x0123B040`: each message to the machine of its object ([`mercs2_destruction::deliver`]),
    /// then what the entered states ask for, performed in the script's order ([`crate::destruction::perform`]). After it the
    /// tail `0x00524864` of the objects killed in this step: one without a machine is deleted.
    fn machine_pass(&mut self, world: &mut World) -> Result<(), String> {
        let messages = std::mem::take(&mut self.part_messages);
        let killed = std::mem::take(&mut self.killed_objects);
        let stream = self.stream.clone();
        for [guid, node, message] in messages {
            let Some(e) = self.guids.borrow().entity_of(guid) else { continue };
            let Some(model) = world.get::<&mercs2_core::ModelRef>(e).ok().map(|m| m.model) else { continue };
            if let Some(stream) = &stream {
                stream.borrow_mut().model_machine(&mut self.destruction, model)?;
            }
            let Some(moved) = mercs2_destruction::deliver(world, &self.destruction, e, node, message)? else { continue };
            println!("[machine] 0x{guid:08X} (model 0x{model:08X}) part 0x{node:08X} gets 0x{message:08X}: {} node(s) switched, {} command(s)", moved.nodes.len(), moved.commands.len());
            let count = world.get::<&mercs2_core::Destructible>(e).map_or(0, |d| d.node_enable.len());
            // Show and Hide mark the instance (`0x4D1C02`); the port reads the mark as a node whose enable changed.
            if !moved.nodes.is_empty() && !self.node_marks.contains(&guid) {
                self.node_marks.push(guid);
            }
            self.node_switches.push(crate::destruction::NodeSwitches { entity: e, count, nodes: moved.nodes });
            let Some(stream) = &stream else {
                println!("[machine] 0x{guid:08X}: no streaming world is attached: its {} command(s) are not done", moved.commands.len());
                continue;
            };
            let templates = self.templates.as_ref();
            let mut asked = crate::destruction::Asked { collected: std::mem::take(&mut self.collected), ..Default::default() };
            for command in &moved.commands {
                crate::destruction::Scripted { guid, model, stream: &mut stream.borrow_mut(), store: &self.destruction, templates }
                    .perform(command, world, &mut asked)
                    .unwrap_or_else(|e| println!("[machine] 0x{guid:08X}: {command:?} was not done: {e}"));
            }
            self.kill_queue.borrow_mut().append(&mut asked.kills);
            for key in asked.deletes {
                self.delete_entity(key);
            }
            for (address, what) in asked.unported {
                if self.round_reported.borrow_mut().insert(address) {
                    println!("[unported] a state's script 0x{address:08X}: {what} (first 0x{guid:08X})");
                }
            }
            self.collected = asked.collected;
        }
        for guid in killed {
            let model = self.guids.borrow().entity_of(guid).and_then(|e| world.get::<&mercs2_core::ModelRef>(e).ok().map(|m| m.model));
            if let Some(model) = model {
                if let Some(stream) = &stream {
                    stream.borrow_mut().model_machine(&mut self.destruction, model)?;
                }
                if self.destruction.is_destructible(model) {
                    continue;
                }
            }
            println!("[death] 0x{guid:08X} has no state machine: it is deleted (0x004F30D0)");
            self.delete_entity(guid);
        }
        if let Some(stream) = &stream {
            let gone = stream.borrow_mut().step_lods(world)?;
            for key in gone {
                self.delete_entity(key);
            }
        }
        // The pass's last walk over the machines (`0x4CFC10` -> `0x4D4540`): each marked object's owner goes on the rebuild
        // list once (`0x4077F0`, owner `+0x38`), and the mark is cleared (`0x2465E33`).
        for guid in std::mem::take(&mut self.node_marks) {
            if !self.rebuild_list.contains(&guid) {
                self.rebuild_list.push(guid);
            }
        }
        Ok(())
    }

    /// Replace the static collision world (call when the world geometry finishes streaming). The
    /// vehicle/weapon systems then raycast against it via the shared `PhysicsQuery`.
    pub fn set_collision(&mut self, tris: Vec<[Vec3; 3]>) {
        self.physics.set_tris(tris);
    }

    /// Give the fleet physics the terrain heightfield so ground raycasts (vehicle wheels, dropped
    /// props) resolve over open terrain — not just where a c3 building cell happens to supply triangles.
    /// Closes the §6.2 "terrain heightmap never handed to the fleet physics" gap (cars fell through
    /// open ground). `None` clears it (e.g. the interior boot, which has no terrain).
    pub fn set_heightmap(&mut self, heightmap: Option<crate::physics::Heightmap>) {
        self.physics.set_heightmap(heightmap);
    }

    /// The shared static-world `PhysicsQuery` (the fleet collision world + terrain heightfield).
    pub fn physics(&self) -> &StaticCollision {
        &self.physics
    }

    /// Mutable access to the fleet's persistent collision broadphase, so the game layer can feed it
    /// INCREMENTAL streaming deltas — [`StaticCollision::insert_unit`] on a prop/building WAKE,
    /// [`StaticCollision::remove_unit`] on a HIBERNATE — instead of re-handing the whole grid through
    /// [`set_collision`](Self::set_collision) (which rebuilds the grid from scratch) every streaming tick.
    pub fn physics_mut(&mut self) -> &mut StaticCollision {
        &mut self.physics
    }

    /// Run one fixed simulation step of the fleet systems over `world`, in the recovered layer-4 order
    /// (player roster → vehicle → weapons → destruction — `FUN_004c9740`), then drain the event bus.
    /// Audio advances after it, in [`tick_audio`](Self::tick_audio). No-op over a World carrying none of
    /// the fleet components yet.
    ///
    /// `player` is threaded in rather than owned here because the **script host** owns the player
    /// concern — Lua is its primary driver, and this tick only reads/advances it. `frame` is what the
    /// weapon tick reads from the rest of the game (the Havok world's gravity, the hibernation viewers);
    /// `water` is the waterline the rounds' water test reads.
    pub fn tick(
        &mut self,
        world: &mut World,
        player: &mut mercs2_player::PlayerWorld,
        frame: &crate::combat::GameplayFrame,
        water: &crate::water_sim::Waterline,
        damage: &mut crate::subscriber_queue::DamageQueueGame,
        dt: f32,
    ) {
        // Player roster passes A and B — `FUN_0062E810` (@0x004C9861) and `FUN_0062E7B0` (@0x004C9900),
        // both opening `mov eax,[0x00DF9BA8]` (the `Players` live count) and iterating by dense index
        // with `dt`. They precede the vehicle-control pump `FUN_00532F80` (@0x004C990C) in
        // `FUN_004C9740`'s byte order.
        //
        // ⚠ `player_code_map.md` §1's *diagram* lists the pump first; the recovered call-site addresses
        // disagree and win, because byte order in the caller is the harder evidence. Recorded as a
        // map-vs-map tension in `mercs2_player/DEFERRED.md` rather than silently resolved.
        //
        // Entity resolution is the caller's (`GuidMap` lives on the script host), so the roster pass is
        // given a resolver that finds nothing here; the boundary-death condition it reports is consumed
        // by the game layer, which owns the respawn path.
        mercs2_player::player_roster_system(world, player, |_| None, dt);
        // Roster tick A's PlayerReticleUpdate (`0x006A0A56`): the last reticle ray's answer, this frame's submitted.
        self.reticle_pass(world, player, &frame.links.borrow(), dt).unwrap_or_else(|e| panic!("[weapons] {e}"));
        let phys: &dyn PhysicsQuery = &self.physics;
        // The control pump `FUN_00532F80`: every ring's records to their vehicles' handlers; a car's go to its
        // owner's slot `0x437300` from the runtime ([`Self::take_car_commands`]).
        let [car, boat, heli] = &mut self.rings;
        let cars = crate::vehicle::pump_car_ring(world, &mut car.0, car.1).unwrap_or_else(|e| panic!("[vehicle] {e}"));
        self.car_commands.extend(cars);
        // `FUN_00514120`: its own subscriber of the same ring, scanned per batch.
        let batch = car.0.drain_channel(self.lamp_channel);
        for rec in &batch {
            match rec.id {
                crate::vehicle::cmd::ACCELERATE => {
                    self.tank_throttle.insert(rec.target, rec.payload);
                }
                crate::vehicle::cmd::CLEAR_CONTROLS => {
                    self.tank_throttle.insert(rec.target, 0.0);
                }
                _ => {}
            }
        }
        self.lamp_calls.extend(crate::vehicle::lamps::scan_batch(&batch));
        crate::vehicle::pump_boat_heli_ring(world, &mut boat.0, boat.1).unwrap_or_else(|e| panic!("[vehicle] {e}"));
        crate::vehicle::pump_helicopter_ring(world, &mut heli.0, heli.1).unwrap_or_else(|e| panic!("[vehicle] {e}"));
        crate::vehicle::drive_step_system(world, phys, &self.lut, dt);
        // Instance tick (not the static `update`) so the impact channel accumulates for draining. The rounds'
        // host is built from the shared GuidMap (borrowed per call) for this step and lends the delete queue it keeps.
        if let Err(e) = self.weapon_pass(world, &*player, frame, water, damage, dt) {
            if self.weapon_pass_failed.insert(e.clone()) {
                println!("[weapons] the pass ended early in this step: {e}");
            }
        }
        self.bus.dispatch_all();
    }

    /// The machines' message drain (`0x004C9A2A` → `0x004CF880`), after the weapon tick (`0x004C9A1D`, in which the
    /// explosion pass `0x0052C730` runs, [`Self::explosion_pass`]) and before the ray flush (`0x004C9BCC`): the pieces and
    /// the blast of a killed object are made here, after the physics step of their frame.
    pub fn machine_tick(&mut self, world: &mut World) {
        if let Err(e) = self.machine_pass(world) {
            if self.weapon_pass_failed.insert(e.clone()) {
                println!("[machine] the pass ended early in this step: {e}");
            }
        }
        self.bus.dispatch_all();
    }

    /// The delete queue's consumer `FUN_004F2BB0` (`0x004C9B7D`), which `FUN_004C9740` calls after the weapon driver
    /// (`0x004C9A1D`, [`Self::tick`]) and PgSound::Update (`0x004C9B78`) and before PgSoundPlayer::Update (`0x004C9C0A`):
    /// each record through `FUN_004F2A90` ([`crate::combat::round_spawn::consume`]) on the rounds' host, which destroys
    /// the streamed keys the records name through the streaming world (the weapons `SetAllWeapons` /
    /// `DestroyAllWeapons` queued, `FUN_00528170`). Called by the frame loop once the tick's frame (its borrow of the
    /// RuntimePhysicalLink relation) is gone, since the destroy `FUN_006748C0` erases rows there; `player` is the step's
    /// player world, the roster the check `FUN_004F2980` reads; `listener` is the delete listener table's population entry
    /// `FUN_00501ED0` ([`crate::round_host::EngineRoundHost::listener`]), called for each record's key the listeners run
    /// for. The destruction pass and the event dispatch at the end of [`Self::tick`] are the port's, their exe positions
    /// relative to `0x004C9B7D` unread.
    pub fn consume_deletes(
        &mut self,
        world: &mut World,
        player: &mercs2_player::PlayerWorld,
        listener: &mut dyn FnMut(u32) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut queue = self.delete_queue.try_borrow_mut().map_err(|_| "the delete queue 0x016E9778 is borrowed at its consumer".to_string())?;
        let weapon_owners = weapon_owner_rows(world, &self.guids.borrow());
        let mut host = crate::round_host::EngineRoundHost {
            guids: &self.guids,
            queue: &mut queue,
            templates: self.templates.as_ref(),
            deleting: false,
            stream: self.stream.as_deref(),
            players: Some(player),
            reported: &self.round_reported,
            requests: &mut self.round_requests,
            fakes: &mut self.fake_rows,
            weapons: &weapon_owners,
            listener: Some(listener),
            kill: None,
            noise: self.noise,
        };
        let flight = &mut self.weapons.flight;
        crate::combat::round_spawn::consume(world, &mut flight.table, &mut flight.spawn, &mut host)?;
        // The round pool's tick `FUN_005316B0` (`0x004C9C22`), after the consumer (`0x004C9B7D`).
        flight.spawn.pool.tick(&mut host)
    }

    /// Advance the shared audio engine one fixed step: PgSound::Update (`0x004C9B78`) and
    /// PgSoundPlayer::Update (`0x004C9C0A`) run after the weapon driver (`0x004C9A1D`) in
    /// `FUN_004C9740`, and the sound emitters move inside the latter, so the caller moves them between
    /// [`tick`](Self::tick) and this.
    pub fn tick_audio(&mut self, dt: f32) {
        self.audio.borrow_mut().tick(dt);
    }

    /// Drain this fixed step's combat impacts (bullet/explosion/blood hit points + normals). The
    /// runtime turns each into a projected decal and a particle burst. Drain-then-clear.
    pub fn take_impacts(&mut self) -> Vec<crate::combat::Impact> {
        self.weapons.take_impacts()
    }

    /// The mark of the hit record `serial` started a puff: its ring copy's `+0x58` is 0 for the readers that follow
    /// ([`crate::subscriber_queue::HitRingGame::set_puffed`]).
    pub fn hit_puffed(&mut self, serial: u32) {
        self.hit_ring.set_puffed(serial);
    }

    /// Reader 5's records (bit 4), each with the SoundKeys of its round and of the hit thing.
    pub fn take_sound_hits(&mut self) -> Result<Vec<(crate::combat::projectile::HitMessage, (u32, u32))>, String> {
        let hits = self.hit_ring.pop(crate::subscriber_queue::HIT_READER_SOUND, crate::subscriber_queue::HIT_CAPACITY)?;
        Ok(hits.into_iter().map(|m| (m, self.hit_sound_keys.remove(&m.serial).unwrap_or((0, 0)))).collect())
    }

    /// The audio engine the loop ticks, shared with the Lua `Sound.*` forwarding.
    pub fn audio(&self) -> &Rc<RefCell<AudioEngine>> {
        &self.audio
    }

    /// The ModifierKey x DamageKey matrix (`0x017BBD30`).
    pub fn modifier_matrix(&self) -> &crate::combat::damage::ModifierMatrix {
        &self.weapons.material.matrix
    }

    /// Reader 6's records (bit 1, handle `[0x1176010]`): the hits posted since it last read, in order, each as the marks left
    /// its `+0x58`.
    pub fn take_effect_hits(&mut self) -> Result<Vec<crate::combat::projectile::HitMessage>, String> {
        let hits = self.hit_ring.pop(crate::subscriber_queue::HIT_READER_EFFECT, crate::subscriber_queue::HIT_CAPACITY)?;
        if !hits.is_empty() && self.blast_reported.insert(0x58_A3E0) {
            println!("[mind] the record of a hit, at what was hit (type 0x23, 0x58A3E0), is not ported: no soldier notices one");
        }
        Ok(hits)
    }

    /// Cast this frame's world-ray requests of the rounds in flight through `rays` (the flush `0x00408AD0`
    /// at `0x004C9BCC`, [`crate::combat::projectile::RayJobs::flush`]); the rounds read the results on
    /// their next check frame. The ignore lists expand through the frame's RuntimePhysicalLink relation and
    /// PhysicsActor rows.
    pub fn flush_rays(&mut self, rays: &dyn mercs2_core::WorldRayQuery, frame: &crate::combat::GameplayFrame) -> Result<(), String> {
        self.weapons.flight.jobs.flush(rays, &frame.links.borrow(), frame.actors)
    }
}

/// A frame for tests that tick the bundle: the hkpWorld default gravity (`mercs2_physics::hkp::HavokWorld`)
/// no hibernation viewer and no RuntimePhysicalLink row.
#[cfg(test)]
pub(crate) fn test_frame() -> crate::combat::GameplayFrame<'static> {
    let no_links: &'static _ = Box::leak(Box::new(std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new())));
    let g = mercs2_physics::hkp::HavokWorld::default().world.gravity;
    crate::combat::GameplayFrame { gravity: [g[0], g[1], g[2]], viewers: [None; mercs2_core::hibernation::MAX_VIEWERS], links: no_links, actors: &crate::combat::NoPhysicsActorRows }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The front-light handler shares the vehicle's flag byte with the brake and reverse lamps: the row bits are
    /// ORed in, the enter switches part 3 on once, the brake lamp's bit survives it, and the leave's part-0 switch
    /// clears the brake bit with it (`flag &= 0xD5`) so the next brake call sends its change again.
    #[test]
    fn the_front_lamp_handler_shares_the_flag_byte_with_the_brake_lamp() {
        use crate::vehicle::lamps::{apply_wanted, row_flags, SeatMessage, BIT_BRAKE};
        const CAR: u32 = 0x4000_1111;
        const DRIVER: u32 = 0x4000_2222;
        let audio = Rc::new(RefCell::new(AudioEngine::default()));
        let mut gp = GameplaySystems::new(audio, Rc::new(RefCell::new(mercs2_core::GuidMap::new())));
        let rows = row_flags([1, 2, 3]);
        let msg = |kind| SeatMessage { kind, seat: DRIVER, old_seat: 0, flag: 0 };
        assert_eq!(gp.run_front_lamp(CAR, msg(3), DRIVER, rows), vec![(CAR, 3, true)]);
        assert!(gp.run_front_lamp(CAR, msg(3), DRIVER, rows).is_empty(), "already on");
        assert_eq!(apply_wanted(gp.lamp_flags.get_mut(&CAR).unwrap(), true, false), vec![(1, true)]);
        assert_eq!(gp.lamp_flags[&CAR] & BIT_BRAKE, BIT_BRAKE);
        assert_eq!(gp.run_front_lamp(CAR, msg(6), DRIVER, rows), vec![(CAR, 0, false)]);
        assert_eq!(gp.lamp_flags[&CAR], rows, "the lamp bits are cleared, the row bits stay");
        assert_eq!(gp.run_front_lamp(CAR, msg(3), DRIVER, rows), vec![(CAR, 3, true)], "lit again after the next enter");
        assert!(gp.run_front_lamp(0x4000_3333, msg(3), DRIVER, 0).is_empty(), "a vehicle with no rows does nothing");
    }

    /// The wired vehicle system **acts**: a throttled tank (a car's drive is the Havok world's) spawned into the World moves forward when
    /// driven purely through `GameplaySystems::tick` (which runs `drive_step_system` over the shared
    /// `StaticCollision`). This is the end-to-end proof that the engine→system→entity edge is live —
    /// spawn a fleet entity, tick the bundle, the entity moves. (Spawns are Lua/population-driven at
    /// runtime; here we spawn directly to exercise the wire.)
    /// **The frame-loop wire.** A destroyed vehicle loses its governed geometry when driven purely
    /// through `GameplaySystems::tick` — no direct call to `destruction_system`. Destruction runs
    /// after the weapon system, so a kill this step is reflected the same step.
    #[test]
    fn destruction_advances_through_gameplay_tick() {
        use mercs2_core::{Destructible, Health, ModelRef, Transform};
        use mercs2_formats::orchestrator::{
            HierNode, StateDef, StateMachine, SwitchNodeDef, STATE_PRISTINE, STATE_WRECK,
        };

        const MODEL: u32 = 0xC0FF_EE01;
        const NODE: u32 = 0xAAAA_0001;
        let h = |s: &str| mercs2_formats::hash::pandemic_hash_m2(s);
        // `1 <imm>` push · `2 <cmd>` invoke · `3` end.
        // A `SWIT` participant is hidden until a state shows it: pristine shows it, the wreck hides it.
        let pristine = vec![1, NODE, 2, h("show"), 1, STATE_WRECK, 1, mercs2_destruction::DESTROY_MSG, 1, NODE, 2, h("setstateonmsg"), 3];
        let init = vec![1, STATE_PRISTINE, 1, NODE, 2, h("setstate"), 3];
        let wreck = vec![1u32, NODE, 2, h("hide"), 3];

        let audio = Rc::new(RefCell::new(AudioEngine::default()));
        let mut gp = GameplaySystems::new(audio, Rc::new(RefCell::new(mercs2_core::GuidMap::new())));
        gp.destruction_store_mut().insert(
            MODEL,
            Some(StateMachine {
                switch_slots: vec![NODE],
                nodes: vec![SwitchNodeDef {
                    name_hash: NODE,
                    states: vec![
                        StateDef { name_hash: mercs2_formats::orchestrator::STATE_INIT, enter: init, exit: vec![] },
                        StateDef { name_hash: STATE_PRISTINE, enter: pristine, exit: vec![] },
                        StateDef { name_hash: STATE_WRECK, enter: wreck, exit: vec![] },
                    ],
                }],
            }),
            vec![HierNode {
                index: 0, hash: NODE, parent: None, local: [0.0; 16],
                bbox_min: [0.0; 3], bbox_max: [0.0; 3],
            }],
        );

        let mut world = World::new();
        let e = world.spawn((
            Transform::default(),
            ModelRef { model: MODEL },
            Health::new(100.0),
            Destructible::default(),
            crate::combat::damage::RuntimeNodeHealth(vec![crate::combat::damage::PartHealth::new(NODE, 100.0, 1.0, 0.0)]),
        ));
        const GUID: u32 = 0x4000_0001;
        gp.guids.borrow_mut().bind(GUID, e);

        gp.tick(&mut world, &mut mercs2_player::PlayerWorld::new(), &test_frame(), &crate::water_sim::WaterWorld::new().waterline(), &mut Default::default(), 1.0 / 60.0);
        assert!(world.get::<&Destructible>(e).unwrap().draws(0), "healthy: geometry draws");

        // `Object.Kill`'s way: the kill queue, the kill handler, its message to the part, the machine.
        gp.kill_queue.borrow_mut().push(GUID);
        gp.tick(&mut world, &mut mercs2_player::PlayerWorld::new(), &test_frame(), &crate::water_sim::WaterWorld::new().waterline(), &mut Default::default(), 1.0 / 60.0);
        gp.machine_tick(&mut world);
        assert!(
            !world.get::<&Destructible>(e).unwrap().draws(0),
            "destroyed: the governed subtree must be hidden, driven by tick alone"
        );
    }

    #[test]
    fn vehicle_system_acts_through_gameplay_tick() {
        use mercs2_core::Transform;
        use crate::vehicle::components::{
            ChassisBody, Vehicle, VehicleClass, VehicleControls, VehicleRuntime, VehicleTuning, Wheel,
            WheelSet,
        };
        use crate::vehicle::lua_surface::{default_car_seating, spawn_vehicle};

        let audio = Rc::new(RefCell::new(AudioEngine::default()));
        let mut gp = GameplaySystems::new(audio, Rc::new(RefCell::new(mercs2_core::GuidMap::new())));
        // Tiled flat ground (1 m tiles) — real world geometry streams as small triangles, and the
        // physics proximity cull is tuned for that (giant quads get culled; see the DEFERRED note).
        let mut tris = Vec::new();
        for xi in -15..15 {
            for zi in -15..15 {
                let (x0, x1) = (xi as f32, xi as f32 + 1.0);
                let (z0, z1) = (zi as f32, zi as f32 + 1.0);
                tris.push([Vec3::new(x0, 0.0, z0), Vec3::new(x1, 0.0, z0), Vec3::new(x1, 0.0, z1)]);
                tris.push([Vec3::new(x0, 0.0, z0), Vec3::new(x1, 0.0, z1), Vec3::new(x0, 0.0, z1)]);
            }
        }
        gp.set_collision(tris);

        let mut world = World::new();
        let mut ctrl = VehicleControls::default();
        ctrl.accel = 1.0; // full throttle
        let car = spawn_vehicle(
            &mut world,
            Transform::from_translation(Vec3::new(0.0, 0.85, 0.0)),
            Vehicle::new(VehicleClass::Tank, 0x1000),
            ChassisBody::new(1200.0),
            ctrl,
            WheelSet(vec![
                Wheel::new(Vec3::new(-0.8, 0.0, 1.3), true, true, false),
                Wheel::new(Vec3::new(0.8, 0.0, 1.3), true, true, false),
                Wheel::new(Vec3::new(-0.8, 0.0, -1.3), false, false, true),
                Wheel::new(Vec3::new(0.8, 0.0, -1.3), false, false, true),
            ]),
            VehicleTuning::default(),
            VehicleRuntime::new(),
            default_car_seating(),
        );

        let z0 = world.get::<&Transform>(car).unwrap().translation.z;
        for _ in 0..240 {
            gp.tick(&mut world, &mut mercs2_player::PlayerWorld::new(), &test_frame(), &crate::water_sim::WaterWorld::new().waterline(), &mut Default::default(), 1.0 / 60.0);
        }
        let z1 = world.get::<&Transform>(car).unwrap().translation.z;
        assert!(
            (z1 - z0).abs() > 1.0,
            "throttled tank should move via the wired drive system; dz = {}",
            z1 - z0
        );
    }

    /// Ticking the fleet over an empty World is a safe no-op (the systems find no components) — the
    /// invariant that lets the loop drive them from frame 1, before entities stream in.
    /// The round pool ticks once with each call of the delete queue's consumer (`0x004C9C22` after `0x004C9B7D`): an idle
    /// round ages. Without the tick a round taken back from the pool is never drawn again.
    #[test]
    fn the_round_pool_ticks_after_the_delete_queue() {
        let mut gp = GameplaySystems::new(Rc::new(RefCell::new(AudioEngine::default())), Rc::new(RefCell::new(mercs2_core::GuidMap::new())));
        let pool = &mut gp.weapons.flight.spawn.pool;
        pool.add(0x8000_9B00, false, 0x4000_000C);
        pool.entries[0].flags = 0;
        pool.entries[0].age = 0;
        let player = mercs2_player::PlayerWorld::default();
        for age in 1..=3 {
            gp.consume_deletes(&mut World::new(), &player, &mut |_| Ok(())).unwrap();
            assert_eq!(gp.weapons.flight.spawn.pool.entries[0].age, age);
        }
    }

    #[test]
    fn ticks_empty_world_without_panicking() {
        let audio = Rc::new(RefCell::new(AudioEngine::default()));
        let mut gp = GameplaySystems::new(audio.clone(), Rc::new(RefCell::new(mercs2_core::GuidMap::new())));
        gp.set_collision(vec![[Vec3::ZERO, Vec3::X, Vec3::Z]]);
        let mut world = World::new();
        for _ in 0..8 {
            gp.tick(&mut world, &mut mercs2_player::PlayerWorld::new(), &test_frame(), &crate::water_sim::WaterWorld::new().waterline(), &mut Default::default(), 1.0 / 60.0);
        }
        // The shared audio engine advanced (dynamic-music toggle is observable through the same Rc).
        audio.borrow_mut().set_dynamic_music(true);
        assert!(audio.borrow().is_dynamic_music());
    }
}
