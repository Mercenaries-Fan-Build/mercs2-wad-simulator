//! `GameRuntime` — the per-frame *game* update, bundled out of the world loop into one tested unit:
//! the wired fleet ([`GameplaySystems`]: physics / vehicle / combat / audio), AI, water, decals and the
//! ambient population. It holds no GPU state, so the whole game-update side is unit-testable without a
//! window. Script `Pg.Spawn`s are not realized here: the streaming executor registers them and builds
//! their entities at activation (`game_world::StreamingWorld::spawn`).

use std::cell::RefCell;
use std::rc::Rc;

use crate::audio::AudioEngine;
use mercs2_core::glam::Vec3;
use mercs2_core::{Entity, World};

use crate::gameplay::GameplaySystems;

/// `f32 [0x1751874]` = 60.0 in all five captures: the session clock's ticks a second (`divss` at `0x6CEE47`).
const SESSION_TICKS_PER_SECOND: f32 = 60.0;

/// The per-frame game update. Owns no GPU state.
pub struct GameRuntime {
    /// Fleet gameplay systems (physics / vehicle / combat / audio), ticked each fixed step.
    pub gameplay: GameplaySystems,
    /// The AI mechanism (recovered action ring + relation matrix). Its per-entity perception update
    /// runs each fixed step over the world (idle until AI entities carry perception components, the
    /// same data-driven way the vehicle/combat systems idle). The one instance the `Ai.*` Lua surface
    /// also drives: shared with the script host ([`crate::script_host::GameScriptHost::ai_world`]).
    pub ai: Rc<RefCell<crate::ai::AiWorld>>,
    /// The water mechanism (static watermap + swim FSM). `tick` advances every `Swimmer` against the
    /// watermap; idle until a watermap is loaded. Buoyancy is applied by the physics side.
    pub water: crate::water_sim::WaterWorld,
    /// The decal mechanism (decaltable + bounded instance pool). `tick` ages the pool and GCs expired
    /// decals; idle until decals are spawned. The render seam draws `decal.iter_live()`.
    pub decal: crate::decal::DecalWorld,
    /// A read of an object's node frame for a mark failed and was logged (once).
    mark_frame_reported: bool,
    /// The decal matrix and effect rows a bullet's hit reads ([`Self::set_impact_tables`]); `None` until the level's are in.
    impact_tables: Option<ImpactTables>,
    /// What a bullet's hit on a model left out, each named once ([`Self::note_once`]).
    impact_notes: std::collections::BTreeSet<String>,
    /// The puffs this step's hits asked for, by the matrix cell's particle word ([`ImpactPuff`]); drained by
    /// [`Self::take_puffs`].
    puffs: Vec<ImpactPuff>,
    /// The sound translator's 3-slot list of hit sounds (`0x5FF9A0`), which reader 5 posts to ([`crate::hit_sound`]); its consumer is not read.
    hit_sounds: crate::hit_sound::HitSoundList,
    /// The Havok world (`mercs2_physics::hkp::HavokWorld`): its clock, gravity and solver info, its
    /// broadphase, its islands, and the bodies of what is awake, which the streamer's
    /// [`crate::game_world::HavokOp`]s bring in and take out ([`Self::apply_havok_ops`]) and the
    /// boats' own. Stepped once each fixed step by [`crate::havok::step`].
    pub havok: mercs2_physics::hkp::HavokWorld,
    /// The game's side of [`Self::havok`]: the add queue, the links and the units' and boats' bodies
    /// ([`crate::havok::HavokGame`]).
    pub havok_game: crate::havok::HavokGame,
    /// The population mechanism (PgSysPopulation spawners + density + death). Ticked via
    /// [`tick_population`](Self::tick_population) (it needs the camera anchor for the death gate), which
    /// hands back the units its spawners chose for the spawn worker. The one instance the
    /// `Ai.TweakAttachedSpawners*` Lua also drives: shared with the script host
    /// ([`crate::script_host::GameScriptHost::population_world`]).
    pub population: Rc<RefCell<crate::population::PopulationWorld>>,
    /// Cumulative count of ambient-population units chosen this session — reported on change so a
    /// boot log shows whether the population pipeline is actually producing units (not just ticking).
    pop_spawned_total: u32,
    /// Combat impacts this step, stashed after their decals are spawned so the render layer can emit a
    /// matching particle burst (muzzle/impact/explosion FX live on the `Scene`, outside this bundle).
    /// Drained by [`take_render_impacts`](Self::take_render_impacts).
    render_impacts: Vec<crate::combat::Impact>,
    /// The session's clock word `[session + 0x20]` (a single-player game's session is mode 2), in 1/60 s: the
    /// snapshot `0x6CECF0` publishes it divided by 60.0 as `[0xDFBD84]` before it advances by `f32(dt · 60)`
    /// (PROVEN bit for bit on all five captures, `handoff/parity/ws-vehicles27/clock3.txt`). STAND-IN for its
    /// origin: it starts at 0 with this runtime; where retail's session starts it (the session ctor
    /// `0x6CD000` zeroes it; the advance `0x6D06A1` is gated on the session's peers) is not read. Only the
    /// player's car drive reads the clock (`0x44A970`'s sine-table term).
    session_clock: f32,
    /// What [`Self::car_frame`] gave for the coming [`Self::tick`]: the frame's seats and the object the camera
    /// follows.
    car_frame: Option<(crate::havok::ScriptSeats, Option<u64>)>,
    /// The part switches `(key, part, on)` the lamp rule `FUN_00514250` sent since the last [`Self::take_lamp_switches`].
    lamp_switches: Vec<(u32, u32, bool)>,
    /// The melee hand-offs already named once ([`melee_tick`]).
    melee_logged: std::collections::BTreeSet<u32>,
}

/// The places in the master tick `0x4C9740`, inside the physics step, at which [`GameRuntime::tick`]'s `slots` is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameSlot {
    /// `0x4C98E4`: the melee object's tick, after the owner updates (`0x4C98AA`), before the seat pump (`0x4C990C`).
    Melee,
    /// `0x4C9939`: the animation pass `0x6955D0` → `0x694D80` → `0x694070` (its knock reader, then its transition reader),
    /// after the HumanStateMachine's reader (`0x4C9916`), before the frame's logging readers and the pump's second call
    /// (`0x4C9C5B`).
    Animation,
}

/// What a [`FrameSlot`] is handed: the Havok world and its game side, the ECS world, the players, the gameplay systems,
/// and the hand-offs already logged once.
pub struct AfterOwners<'a> {
    pub havok: &'a mut mercs2_physics::hkp::HavokWorld,
    pub game: &'a mut crate::havok::HavokGame,
    pub ecs: &'a mut World,
    pub player: &'a mercs2_player::PlayerWorld,
    pub gameplay: &'a GameplaySystems,
    pub logged: &'a mut std::collections::BTreeSet<u32>,
}

/// A camera message ring post of nine words (record, its second float, the position, the key).
fn camera_post(c: [u32; 9]) -> crate::camera_shake::CameraPost {
    let f = f32::from_bits;
    crate::camera_shake::CameraPost {
        record: crate::vehicle::controls::CameraRecord { h0: c[0], h1: c[1], id: c[2], value: f(c[3]) },
        f2: f(c[4]),
        pos: [f(c[5]), f(c[6]), f(c[7])],
        key: c[8],
    }
}

/// The melee object's tick ([`crate::melee`]) in the master tick's slot `0x4C98E4`, and what it hands on: the AI-ring posts,
/// the damage messages, the RTHuman writes, the turns, the camera posts (into `camera`, posted after the frame's step), and
/// one line for each unported hand-off.
fn melee_tick(c: &mut AfterOwners<'_>, host: &crate::script_host::GameScriptHost, stream: Option<&RefCell<crate::game_world::StreamingWorld>>, guids: &mercs2_core::GuidMap, camera: &mut Vec<[u32; 9]>) {
    let (clips, requests) = match crate::melee::take_inputs(c.game) {
        Ok(inputs) => inputs,
        Err(e) => {
            eprintln!("[melee] {e}");
            return;
        }
    };
    if clips.is_empty() && requests.is_empty() {
        return;
    }
    let ecs: &World = c.ecs;
    let out = {
        let mut w = crate::melee::EngineMelee {
            ecs,
            guids,
            havok: &mut *c.havok,
            game: &*c.game,
            stream,
            host,
            players: c.player,
            matrix: c.gameplay.modifier_matrix(),
            templates: c.gameplay.weapon_templates(),
        };
        // A part the port lacks (a physics agent of a query) stops the frame's melee work: it is named and nothing of
        // that frame's requests or hits is applied.
        match crate::melee::run(&mut w, &clips, &requests) {
            Ok(out) => out,
            Err(e) => {
                eprintln!("[unported] [melee] the melee tick stopped: {e}");
                return;
            }
        }
    };
    for m in &out.ai_posts {
        println!("[melee] post {{0x{:08X}, 0x{:08X}, 0}}", m[0], m[1]);
        if !c.game.ai_ring.post(*m) {
            eprintln!("[melee] the AI message ring dropped {{0x{:08X}, 0x{:08X}, 0}}", m[0], m[1]);
        }
    }
    for k in &out.knocks {
        println!("[melee] knock 0x{:08X} force {} dir {:?} at {:?}", k.guid, k.force, k.dir, k.point);
        c.game.knock_queue.post(*k);
    }
    for d in &out.damage {
        println!("[melee] damage 0x{:08X} amount {} by 0x{:08X} class {}", d.guid, d.amount, d.words_18[0], d.class());
        c.game.damage_queue.queue.post(&d.to_slot());
    }
    let rt = |guid: u32, f: &mut dyn FnMut(&mut mercs2_core::RtHuman)| {
        if let Some(e) = guids.entity_of(guid) {
            if let Ok(mut r) = ecs.get::<&mut mercs2_core::RtHuman>(e) {
                f(&mut r);
            }
        }
    };
    for &(guid, target) in &out.targets {
        rt(guid, &mut |r| r.words_40[1] = target);
    }
    for &(guid, time) in &out.knock_times {
        println!("[melee] 0x{guid:08X} lies {time} s");
        rt(guid, &mut |r| r.words_18[8] = time);
    }
    for &(guid, _, quat) in &out.turns {
        if let Some(e) = guids.entity_of(guid) {
            if let Ok(mut t) = ecs.get::<&mut mercs2_core::Transform>(e) {
                t.rotation = mercs2_core::glam::Quat::from_array(quat);
            }
        }
    }
    camera.extend_from_slice(&out.camera);
    for (address, line) in &out.unported {
        if c.logged.insert(*address) {
            println!("[unported] {line}");
        }
    }
}

/// The animation pass's `0x694070` in the master tick's slot `0x4C9939` ([`FrameSlot::Animation`]):
/// 1. its knock reader (the knock queue's bit 1, `0x2463624`): each record to `0x696C20`, the struck man's bone controllers'
///    `+0x3C`, of which only his RagdollController's does something (`0x6919A0`, [`crate::ragdoll::Ragdolls::knock`],
///    with the up of his transform `0x665AF0`); an object that is no human has no RagdollController (INFERRED);
/// 2. its transition reader ([`crate::spawn::drain_transitions`]), and for each record his RagdollController's `+0x34`
///    ([`crate::ragdoll::transition`]);
/// 3. the RagdollControllers' update `0x691390` (its added gravity `0x691EE0` and kept shove `0x6920B0`, called after the
///    transitions in the hit's frame: `hits_calls.tsv` of `melee/hero_bash_knock_hits` `1219_223830`),
///    [`crate::ragdoll::Ragdolls::impulses`].
fn animation_slot(c: &mut AfterOwners<'_>, stream: Option<&RefCell<crate::game_world::StreamingWorld>>, guids: &Rc<RefCell<mercs2_core::GuidMap>>, dt: f32) {
    animation_transitions(c, stream, guids);
    c.game.ragdolls.impulses(c.havok, dt);
}

fn animation_transitions(c: &mut AfterOwners<'_>, stream: Option<&RefCell<crate::game_world::StreamingWorld>>, guids: &Rc<RefCell<mercs2_core::GuidMap>>) {
    use mercs2_core::glam::{Quat, Vec3};
    while let Some(r) = c.game.knock_queue.pop(crate::subscriber_queue::KNOCK_ANIM) {
        let entity = guids.borrow().entity_of(r.guid);
        if !entity.is_some_and(|e| c.ecs.get::<&crate::spawn::HumanAnimationControllerNEW>(e).is_ok()) {
            continue;
        }
        let up = guids.borrow().scene(r.guid).map_or(Vec3::Y, |s| Quat::from_array(s.quat) * Vec3::Y);
        c.game.ragdolls.knock(&r, up);
    }
    let t = match crate::spawn::drain_transitions(c.ecs, &mut c.game.transition_queue) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[anim] the transition reader 0x694070: {e}");
            return;
        }
    };
    for &(guid, yaw) in &t.turns {
        let actor = guids.borrow().entity_of(guid).and_then(|e| c.ecs.get::<&crate::physics::hkp::character::HumanPhysicsActor>(e).ok().map(|a| (*a).clone()));
        if let Some(actor) = actor {
            c.game.turn_human(c.havok, &actor, yaw);
        }
    }
    let mut unported: Vec<(u32, u32)> = t.unported.into_iter().flat_map(|(g, a)| a.into_iter().map(move |a| (g, a))).collect();
    unported.sort_unstable();
    for (guid, a) in unported {
        if c.logged.insert(a) {
            let what = crate::spawn::UNPORTED_IN_UPDATE.iter().find(|u| u.0 == a).map_or("(no entry)", |u| u.1);
            println!("[unported] 0x{a:08X} human 0x{guid:08X}: the transition reader reached it, {what}; the reader goes on");
        }
    }
    if t.ragdolls.is_empty() {
        return;
    }
    let Some(stream) = stream else {
        c.game.note_unported("0x691CE0: a transition with no streaming world to build a ragdoll from".to_string());
        return;
    };
    if let Err(e) = crate::ragdoll::load_template(c.game, stream) {
        c.game.note_unported(format!("0x43D800: no ragdoll is built: {e}"));
        return;
    }
    let entity_of = |guid: u32| guids.borrow().entity_of(guid);
    let mut skeleton = |guid: u32| stream.borrow_mut().soldier_skeleton(guid);
    let records = |guid: u32| crate::spawn::instance_pose_records(guids, guid);
    let mut reads = crate::ragdoll::Reads { entity_of: &entity_of, skeleton: &mut skeleton, records: &records };
    for guid in t.ragdolls {
        crate::ragdoll::transition(c.ecs, c.game, c.havok, guid, &mut reads);
    }
}

/// The PhysicsActor (`0x017BF888`) rows as the port models them ([`crate::game_world::StreamingWorld::physics_actor_given`]):
/// a key holds one, with its object, exactly while it is awake (its SceneObject row's state 2 in the entity-key
/// world). INFERRED, the same model as the give's; in both captures the hero's carried weapons, attached under it,
/// each hold a row (`handoff/parity/ws-weapons47/hero_links.txt`). A key the world is being changed under is an error.
pub struct AwakeActorRows(pub Rc<RefCell<mercs2_core::GuidMap>>);

impl std::fmt::Debug for AwakeActorRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AwakeActorRows")
    }
}

impl crate::combat::PhysicsActorRows for AwakeActorRows {
    fn holds_actor(&self, key: u32) -> Result<bool, String> {
        let guids = self.0.try_borrow().map_err(|_| format!("0x0062E540: the PhysicsActor row of 0x{key:08X} is asked while the entity-key world is being changed"))?;
        Ok(guids.state(key) == Some(2))
    }
}

/// The tables a bullet's hit reads: the decal matrices (surface key x DamageKey -> cell) and the `decaltable` effect rows
/// the cell's first dword names ([`crate::asset::AssetSource::load_impact_tables`]).
#[derive(Clone, Debug, Default)]
pub struct ImpactTables {
    /// Matrix A (`0x00DF6B20`, `materialparam` type 5): the hit of a round that hurts the struck surface.
    pub matrix: crate::decal::DecalMatrix,
    /// Matrix B (`0x00DF6B44`, type 6): the hit of a round that does not.
    pub matrix_b: crate::decal::DecalMatrix,
    /// The effect table E (`0x017BBD50`, `materialparam` type 2): reader 6's template by the hit thing's key and the DamageKey.
    pub particles: crate::decal::table::ParticleMatrix,
    /// The material key table (`materialparam` type 3, `FUN_00632E00`, 115 x 103; `0x6340E0`): reader 5's cue by a pair of SoundKeys.
    pub sound: crate::decal::table::ParticleMatrix,
    pub effects: crate::decal::EffectTable,
}

/// The particle effect a hit asks for: the template's name hash (the matrix cell's second dword, `FUN_0049CAF0`'s argument, stored in
/// the hit's FX record at `+0x1F0`; or table E's cell, reader 6), where the hit landed and the frame the template is spawned in
/// ([`crate::impact_puff::hit_frame`] for the mark's, [`crate::hit_effect::frame`] for reader 6's).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImpactPuff {
    pub particle: u32,
    pub position: Vec3,
    pub rotation: mercs2_core::glam::Quat,
}

/// Map a combat [`ImpactKind`](crate::combat::ImpactKind) to the decal it leaves.
fn impact_decal_type(kind: crate::combat::ImpactKind) -> crate::decal::DecalType {
    match kind {
        crate::combat::ImpactKind::Bullet => crate::decal::DecalType::BulletHole,
        crate::combat::ImpactKind::Blood => crate::decal::DecalType::Blood,
    }
}

/// A population spawner owner's health fraction for the `Health*` unit rules — `FUN_004E3DD0`'s
/// whole-object branch (runtime spawner `+0x48 == -1`): the owner's health `cur / max` clamped to
/// `0..=1`; 0 when the owner has no live entity, no `Health`, or `max < 1e-4` (`DAT_00B977F8`).
/// Retail's other branch (`+0x48` = a node hash: the owner's `RuntimeNodeHealth` node, u16 `max` at
/// `+4` and `cur` at `+6`) is not modelled — the spawner field that sets `+0x48` is not traced.
pub fn spawner_owner_health(world: &World, owner: Option<Entity>) -> f32 {
    const MIN_MAX: f32 = 1e-4;
    match owner.and_then(|e| world.get::<&mercs2_core::Health>(e).ok().map(|h| *h)) {
        Some(h) if h.max >= MIN_MAX => (h.cur / h.max).clamp(0.0, 1.0),
        _ => 0.0,
    }
}

/// Run `each` for every owner of the rebuild list, in its order, going on after an error: the exe's loop takes the next
/// owner also when one's build is refused (`0x431828` returns, `0x4034C5`..`0x403416`). The errors, joined.
fn for_every_owner(owners: Vec<u32>, each: impl FnMut(u32) -> Result<(), String>) -> Result<(), String> {
    let errors: Vec<String> = owners.into_iter().map(each).filter_map(Result::err).collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Any unit vector perpendicular to `n` — the decal's surface tangent (the projection basis; the exact
/// roll is cosmetic).
fn perp(n: Vec3) -> Vec3 {
    let axis = if n.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    n.cross(axis).normalize_or_zero()
}

impl GameRuntime {
    /// The mark an impact leaves. One that struck an object is tied to the node it hit, in that node's frame as the exe
    /// keeps it (`FUN_00499810`); the object's frame unread, it stays where the hit put it and the read is logged once.
    fn spawn_impact_decal(&mut self, imp: &crate::combat::Impact) -> bool {
        if imp.kind == crate::combat::ImpactKind::Bullet {
            match imp.target {
                Some(t) => {
                    if !self.spawn_surface_marks(imp, t) {
                        self.spawn_terrain_hit(imp, t);
                    }
                }
                None => self.note_once("a bullet hit with no struck object recorded: no mark and no puff"),
            }
            return true;
        }
        let Some(idx) = self.decal.spawn(impact_decal_type(imp.kind), imp.position, imp.normal, perp(imp.normal)) else { return false };
        let Some(t) = imp.target else { return false };
        match self.gameplay.mark_frame(t.guid, t.node) {
            Ok(Some(m)) => self.decal.pool.anchor(idx, t.guid, t.node, mercs2_core::glam::Mat4::from_cols_array(&m)),
            Ok(None) => {}
            Err(e) => {
                if !std::mem::replace(&mut self.mark_frame_reported, true) {
                    println!("[decal] a mark on 0x{:08X} node 0x{:08X} is kept in world space: {e}", t.guid, t.node);
                }
            }
        }
        false
    }

    /// Say `what` once, by name, as a step the port has not read or a hit it cannot give a mark.
    fn note_once(&mut self, what: impl Into<String>) {
        let what = what.into();
        if self.impact_notes.insert(what.clone()) {
            println!("[decal] {what}");
        }
    }

    /// Install the level's decal matrix and effect rows ([`ImpactTables`]).
    pub fn set_impact_tables(&mut self, tables: ImpactTables) {
        self.impact_tables = Some(tables);
    }

    /// The decal pictures the effect rows name, which the renderer loads once.
    pub fn impact_pictures(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.impact_tables.iter().flat_map(|t| t.effects.rows().map(|r| r.decal)).filter(|&h| h != 0).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The puffs the hits since the last call asked for.
    pub fn take_puffs(&mut self) -> Vec<ImpactPuff> {
        std::mem::take(&mut self.puffs)
    }

    /// A bullet's hit on an object (`FUN_0049718B`): the object's own triangles near the hit, kept by the exe's test; for each
    /// surface key among them the matrix cell of (key, the round's DamageKey) names the effect row, whose picture and size
    /// the mark takes, and whose second dword is the puff. The triangles of that surface are the mark.
    /// `false` for an object with no RuntimeSceneObject, which the caller treats as ground.
    fn spawn_surface_marks(&mut self, imp: &crate::combat::Impact, t: crate::combat::ImpactTarget) -> bool {
        let Some(tables) = self.impact_tables.clone() else {
            self.note_once("a bullet hit an object but the decal matrix and effect rows are not loaded: no mark, no puff");
            return true;
        };
        let cands = match self.gameplay.hit_candidates(t.guid, imp.position, imp.normal) {
            Ok(Some(c)) => c,
            Ok(None) => return false,
            Err(e) => {
                self.note_once(format!("a bullet hit an object whose triangles could not be read: no mark, no puff: {e}"));
                return true;
            }
        };
        if cands.is_empty() {
            self.note_once("a bullet hit an object but no triangle of its model passes the keep test (a part moved from its rest pose is searched at rest): no mark, no puff");
            return true;
        }
        // `FUN_00497180`'s `sel` (`FUN_0049718B` `[ebp+0x1C]`): matrix A for a round that hurts what it struck, B for one that does not.
        let matrix = if imp.hurts { &tables.matrix } else { &tables.matrix_b };
        let mut done: Vec<u32> = Vec::new();
        for c in &cands {
            if done.contains(&c.surface_key) {
                continue;
            }
            done.push(c.surface_key);
            let Some(cell) = matrix.cell(c.surface_key, imp.damage_key) else { continue };
            let picture = crate::decal::effect_for(matrix, &tables.effects, c.surface_key, imp.damage_key).map(|r| (r.decal, r.width));
            self.note_once(format!(
                "a hit on surface 0x{:08X} by DamageKey 0x{:08X} (matrix {}): cell {:08X?} -> picture and size {:08X?}",
                c.surface_key, imp.damage_key, if imp.hurts { "A" } else { "B" }, cell, picture
            ));
            // `FUN_0049718B` `0x497EE4`..: the whole effect block, particle word included, runs only for a cell whose first dword
            // names an effect row (the gate `cmp [esp+0x88], 0` at `0x497F0B`).
            let Some(row) = crate::decal::effect_for(matrix, &tables.effects, c.surface_key, imp.damage_key) else { continue };
            if cell[1] != 0 {
                self.puffs.push(ImpactPuff { particle: cell[1], position: imp.position, rotation: crate::impact_puff::hit_frame(imp.position, imp.normal).1 });
                // `FUN_0049718B` `0x498034`: the puff-started byte `FUN_00497180` writes through its last argument, the hit record's `+0x58`.
                self.gameplay.hit_puffed(imp.hit_serial);
            }
            let tris: Vec<crate::decal::MarkTri> = cands
                .iter()
                .filter(|k| k.surface_key == c.surface_key)
                .map(|k| crate::decal::MarkTri { pos: k.tri, uv: k.uv })
                .collect();
            let mark = crate::decal::Mark { picture: row.decal, tris, damage_key: imp.damage_key };
            let Some(idx) = self.decal.spawn_mark(imp.position, imp.normal, perp(imp.normal), row.width, mark) else { continue };
            match self.gameplay.mark_frame(t.guid, t.node) {
                Ok(Some(m)) => self.decal.pool.anchor(idx, t.guid, t.node, mercs2_core::glam::Mat4::from_cols_array(&m)),
                Ok(None) => {}
                Err(e) => {
                    if !std::mem::replace(&mut self.mark_frame_reported, true) {
                        println!("[decal] a mark on 0x{:08X} node 0x{:08X} is kept in world space: {e}", t.guid, t.node);
                    }
                }
            }
        }
        true
    }

    /// A bullet's hit on what has no RuntimeSceneObject: a terrain cell, whose surface is its collider's subpart
    /// ([`crate::havok::HavokGame::terrain_surface`]; `HANDOVER_READS_6I` section 4). That key is a row of the decal matrix the
    /// round reads ([`Self::spawn_surface_marks`]'s choice), and its cell names the effect row and the puff template. The
    /// cell's triangles that the exe's mark search would take are not read here: a terrain hit gets the puff and no mark.
    fn spawn_terrain_hit(&mut self, imp: &crate::combat::Impact, t: crate::combat::ImpactTarget) {
        let Some(tables) = self.impact_tables.clone() else {
            self.note_once("a bullet hit the ground but the decal matrix and effect rows are not loaded: no puff");
            return;
        };
        let surface = self.havok_game.terrain_surface(&self.havok, t.guid, imp.link_index, [imp.shape_key as u16, (imp.shape_key >> 16) as u16]);
        if surface == 0 {
            self.note_once(format!("a bullet hit 0x{:08X}, which has no RuntimeSceneObject and is not a terrain cell collider: no mark and no puff", t.guid));
            return;
        }
        let matrix = if imp.hurts { &tables.matrix } else { &tables.matrix_b };
        let cell = matrix.cell(surface, imp.damage_key);
        self.note_once(format!(
            "a hit on terrain surface 0x{surface:08X} by DamageKey 0x{:08X} (matrix {}): cell {cell:08X?}",
            imp.damage_key,
            if imp.hurts { "A" } else { "B" }
        ));
        let Some(cell) = cell else { return };
        if crate::decal::effect_for(matrix, &tables.effects, surface, imp.damage_key).is_none() {
            return;
        }
        self.note_once("the cell's effect row of a terrain hit names a mark, whose triangles (the terrain mesh the exe's search reads) are not read here: the puff only");
        if cell[1] != 0 {
            self.puffs.push(ImpactPuff { particle: cell[1], position: imp.position, rotation: crate::impact_puff::hit_frame(imp.position, imp.normal).1 });
            self.gameplay.hit_puffed(imp.hit_serial);
        }
    }

    /// Reader 6 of the hit ring (`0x62E990`, [`crate::hit_effect`]): each record the marks left no puff for, whose damage reaches 5.0
    /// or whose surface is water, starts the template effect table E names for its key and DamageKey. The row key is the record's
    /// `+0x4C`, except for a terrain cell, whose key is the cell's terrain surface (`0x632050`'s class-13 branch, `0x41D410`;
    /// [`crate::havok::HavokGame::terrain_surface`]).
    fn read_effect_hits(&mut self) {
        let hits = match self.gameplay.take_effect_hits() {
            Ok(h) => h,
            Err(e) => {
                self.note_once(format!("reader 6 of the hit ring could not pop its records: {e}"));
                return;
            }
        };
        let Some(tables) = self.impact_tables.as_ref() else {
            if !hits.is_empty() {
                self.note_once("a hit reached reader 6 but effect table E is not loaded: no effect");
            }
            return;
        };
        let mut started = Vec::new();
        for m in &hits {
            let terrain = if m.hit != 0 { self.havok_game.terrain_surface(&self.havok, m.hit, m.body, [m.shape_key as u16, (m.shape_key >> 16) as u16]) } else { 0 };
            let key = if terrain != 0 { terrain } else { m.particle_key };
            if let Some(e) = crate::hit_effect::read(m, key, &tables.particles) {
                let said = format!(
                    "reader 6: a hit with row key 0x{key:08X} and DamageKey 0x{:08X} starts template 0x{:08X} (first: object 0x{:08X} at {:?}, normal {:?}, damage {})",
                    m.damage_key, e.template, m.hit, e.position, m.normal, m.amount
                );
                started.push((ImpactPuff { particle: e.template, position: e.position, rotation: e.rotation }, key, m.damage_key, said));
            }
        }
        for (puff, key, damage_key, said) in started {
            if self.impact_notes.insert(format!("reader 6 {key:08X} {damage_key:08X} {:08X}", puff.particle)) {
                println!("[decal] {said}");
            }
            self.puffs.push(puff);
        }
    }

    /// Reader 5 of the hit ring ([`crate::hit_sound`]): each record's guard, force and cue. The thing's SoundKey is the terrain key for a
    /// terrain cell (`0x632150`'s class-13 branch). The translator's update resets the 3-slot list before the readers (`0x5FD920`), and
    /// what the readers posted is started at the end ([`Self::start_hit_sounds`]). Each distinct (keys, cue) is said once.
    fn read_sound_hits(&mut self) {
        self.hit_sounds.reset();
        let hits = match self.gameplay.take_sound_hits() {
            Ok(h) => h,
            Err(e) => {
                self.note_once(format!("reader 5 of the hit ring could not pop its records: {e}"));
                return;
            }
        };
        let Some(tables) = self.impact_tables.as_ref() else { return };
        let mut said = Vec::new();
        for (m, (round_key, mut object_key)) in hits {
            let terrain = if m.hit != 0 { self.havok_game.terrain_surface(&self.havok, m.hit, m.body, [m.shape_key as u16, (m.shape_key >> 16) as u16]) } else { 0 };
            if terrain != 0 {
                object_key = terrain;
            } else if m.surface_key == crate::hit_effect::WATER {
                // the water's SoundKey is not a record of any template: the hit's own surface key stands for it (INFERRED)
                object_key = m.surface_key;
            }
            let outcome = crate::hit_sound::read(&m, &tables.matrix, self.gameplay.modifier_matrix(), &tables.sound, round_key, object_key, &mut self.hit_sounds);
            said.push((m.hit, m.surface_key, m.particle_key, outcome));
        }
        for (hit, surface, particle_key, outcome) in said {
            let line = match outcome {
                crate::hit_sound::Outcome::Guarded(word) => format!("reader 5: guard: matrix A cell +0x0C 0x{word:08X} for row 0x{particle_key:08X} skips the sound (posted {{1.0, 20.0}} to the 3-slot list)"),
                crate::hit_sound::Outcome::Cue { cue, force, keys } => format!(
                    "reader 5: round SoundKey 0x{:08X} x thing SoundKey 0x{:08X} (surface 0x{surface:08X}, object 0x{hit:08X}) -> cue 0x{cue:08X}, force {force}",
                    keys.0, keys.1
                ),
            };
            if self.impact_notes.insert(line.clone()) {
                println!("[decal] {line}");
            }
        }
        self.start_hit_sounds();
    }

    /// The cues the 3-slot list holds after this update's readers. **STAND-IN**: the list's consumer (the exe's reader of the translator
    /// `+0x50`..`+0x7F`) is not read, so each entry's cue (a cue guid of the shipped sound databases: the material key table's cells and
    /// the decal matrix's sound word are both guids there) is started once, positional, at the hit, with the entry's first float (1.0) as
    /// the value of the cue's local parameter (INFERRED); the entry's second float (the guard's 20.0 or the force, the key the list
    /// ranks by) is kept in the list and applied to nothing.
    fn start_hit_sounds(&mut self) {
        let entries: Vec<crate::hit_sound::SlotEntry> = self.hit_sounds.entries().to_vec();
        if entries.is_empty() {
            return;
        }
        let audio = self.gameplay.audio().clone();
        for e in entries {
            // A cue with a cue-local curve parameter is silent until a start gives it a value (the tree, building and glass cues of the
            // material key table have one each, and play 0 of 10 starts without): INFERRED that the list entry's first float, 1.0, is
            // that value.
            let started = {
                let mut engine = audio.borrow_mut();
                let params: Vec<(u32, f32)> = engine.cue_param_hashes(e.word).into_iter().map(|p| (p, e.first)).collect();
                engine.cue_sound_with_params(e.word, Some(Vec3::from(e.at)), &params)
            };
            let played = started.is_ok();
            let line = match started {
                Ok(handle) => format!(
                    "hit sound: cue 0x{:08X} started at {:?} (list floats {} and {}), waves (bank, index, clip) {:08X?}",
                    e.word, e.at, e.first, e.second, audio.borrow().cue_waves(handle)
                ),
                Err(err) => format!("hit sound: cue 0x{:08X} refused: {err:?}", e.word),
            };
            if self.impact_notes.insert(format!("hit sound cue {:08X} {played}", e.word)) {
                println!("[sound] {line}");
            }
        }
    }

    /// A runtime driving `audio` (shared with the Lua `Sound.*` forwarding so one engine is both cued
    /// and ticked) and `ai` (shared with the Lua `Ai.*` forwarding so one AI state is both ordered and
    /// ticked) and `population` (shared with the Lua `Ai.TweakAttachedSpawners*` forwarding so one
    /// population is both tweaked and ticked) and `guids` (the script host's entity-key world, which the rounds'
    /// host reads and writes each step).
    pub fn new(
        audio: Rc<RefCell<AudioEngine>>,
        ai: Rc<RefCell<crate::ai::AiWorld>>,
        population: Rc<RefCell<crate::population::PopulationWorld>>,
        guids: Rc<RefCell<mercs2_core::GuidMap>>,
    ) -> Self {
        GameRuntime {
            gameplay: GameplaySystems::new(audio, guids),
            ai,
            water: crate::water_sim::WaterWorld::new(),
            decal: crate::decal::DecalWorld::new(),
            mark_frame_reported: false,
            impact_tables: None,
            impact_notes: std::collections::BTreeSet::new(),
            puffs: Vec::new(),
            hit_sounds: crate::hit_sound::HitSoundList::default(),
            havok: mercs2_physics::hkp::HavokWorld::default(),
            havok_game: crate::havok::HavokGame::default(),
            population,
            pop_spawned_total: 0,
            render_impacts: Vec::new(),
            session_clock: 0.0,
            car_frame: None,
            lamp_switches: Vec::new(),
            melee_logged: std::collections::BTreeSet::new(),
        }
    }

    /// The lamp switches the rule sent, for the streaming world's `switch_vehicle_part`.
    pub fn take_lamp_switches(&mut self) -> Vec<(u32, u32, bool)> {
        std::mem::take(&mut self.lamp_switches)
    }

    /// What the cars' step reads of the coming [`Self::tick`]: `seats`, the frame's view of the streaming world's seat
    /// relations ([`crate::havok::ScriptSeats::of_stream`]), which answers the driver lookup `0x5362E0`, the link event
    /// slot `0x433430` and the pump's link-event arm, and `followed`, the object the gameplay camera follows (the
    /// hero's vehicle when seated, else the local character), which stands as the player table's entry 0
    /// (`[0x11761B0] + 0x200`: camera owner 0's record `+0x1E0`, whose `+0x20` the captures hold as the followed
    /// object; INFERRED, its writer is not read); entries 1–4 null (all five captures).
    pub fn car_frame(&mut self, seats: crate::havok::ScriptSeats, followed: Option<u64>) {
        self.car_frame = Some((seats, followed));
    }

    /// Hand the population its unit lists ([`crate::game_world::PopulationData`]). Call before
    /// [`load_population_spawners`](Self::load_population_spawners): spawners are checked against the
    /// lists when they register.
    pub fn set_population_data(&mut self, data: crate::game_world::PopulationData) {
        self.population.borrow_mut().units = data.catalog;
    }

    /// Hand the fleet physics its static collision world (the streamed structural geometry). See
    /// [`GameplaySystems::set_collision`].
    pub fn set_collision(&mut self, tris: Vec<[Vec3; 3]>) {
        self.gameplay.set_collision(tris);
    }

    /// Hand the fleet physics the terrain heightfield (open-ground raycasts). See
    /// [`GameplaySystems::set_heightmap`].
    pub fn set_heightmap(&mut self, heightmap: Option<crate::physics::Heightmap>) {
        self.gameplay.set_heightmap(heightmap);
    }

    /// Advance the per-frame game update one fixed step over `world`: the fleet gameplay systems
    /// (physics / vehicle / combat; audio follows in [`GameplaySystems::tick_audio`]), the AI per-entity perception update (§2.4), the water swim
    /// FSM, and the decal pool aging. Every one idles until entities/content carry their components —
    /// the same data-driven way the engine's systems idle. (Population needs the camera anchor, so it's
    /// [`tick_population`](Self::tick_population).)
    ///
    /// `player` is the script host's [`mercs2_player::PlayerWorld`], passed through to the roster
    /// passes that open the recovered layer-4 order.
    ///
    /// `frame` is what the weapon tick reads from the rest of the game ([`Self::frame`]).
    ///
    /// `slots` is called at each [`FrameSlot`] inside the physics step: [`FrameSlot::Melee`] after the owner updates,
    /// [`FrameSlot::Animation`] after the HumanStateMachine's reader.
    pub fn tick(
        &mut self,
        world: &mut World,
        player: &mut mercs2_player::PlayerWorld,
        frame: &crate::combat::GameplayFrame,
        dt: f32,
        slots: &mut dyn FnMut(FrameSlot, &mut AfterOwners<'_>) -> Result<(), String>,
    ) {
        // The water clock first. The master tick `FUN_004C9740` waits at `0x4C9847` on the done flag
        // `0x014A2780` of frame-graph node 1, whose job `0x0E` is `0xE4FBF71F` (`0x46A2F0` → `0x46A8B0` →
        // `FUN_00466B80`, the clock step); the wait is unconditional and comes before the weapon tick
        // (`0x4C9A1D`) and the physics stepper (`0x4C988F`). Node layout and job ids from the capture
        // (`0x014A2718`, `0x00D2D6FC` = 0x0E).
        self.water.advance_waterline_clock(dt);
        // The waterline the rounds' water test reads, a borrow of `self.water` beside `self.gameplay`.
        self.gameplay.tick(world, player, frame, &self.water.waterline(), &mut self.havok_game.damage_queue, dt);
        // A killed human's `Die` or `DieAnimatedRagdoll` (0x521810 → the post 0x423D10), which his state machine's reader
        // takes after the seat pump.
        for m in self.gameplay.take_human_deaths() {
            self.havok_game.ai_ring.post(m);
        }
        self.gameplay.push_step(&mut self.havok, &mut self.havok_game, dt);
        // What the cars' step reads: the published clock, the player table and the seats ([`Self::car_frame`],
        // the players' characters from the roster).
        self.havok_game.car_inputs = self.car_inputs(player).unwrap_or_else(|e| panic!("[havok] {e}"));
        // Boats float on this runtime's water and query the ground through the Havok world's terrain
        // cells; their bodies and the awake units' are the Havok world's.
        // The rings' records of this frame for the physics owner queue `[0x1175038]`, which the step's first substep
        // dispatches to the owners (`0x413F90`).
        self.havok_game.owner_queue.car.extend(self.gameplay.take_car_commands());
        self.havok_game.owner_queue.heli.extend(self.gameplay.take_heli_commands());
        // The seat pump `0x532F80` (`0x4C990C`), which the step runs where the master tick does: after the owner
        // updates (`0x4C98AA`) and before the physics pump's second call (`0x4C9C5B`). Its first loop takes the
        // link events.
        let guids = self.gameplay.guids().clone();
        let (gameplay, logged, player) = (&self.gameplay, &mut self.melee_logged, &*player);
        let mut seat_pump = |havok: &mut mercs2_physics::hkp::HavokWorld, game: &mut crate::havok::HavokGame, world: &mut World| -> Result<(), String> {
            slots(FrameSlot::Melee, &mut AfterOwners { havok: &mut *havok, game: &mut *game, ecs: &mut *world, player, gameplay, logged: &mut *logged })?;
            crate::riding::seat_pump(game, world, &guids.borrow()).map_err(|e| format!("[riding] {e}"))?;
            // The HumanStateMachine's event reader (0x4F90C0 at 0x4C9916, after the seat pump).
            {
                let g = guids.borrow();
                let crate::havok::HavokGame { ai_ring, transition_queue, .. } = &mut *game;
                crate::spawn::hsm_ring_reader(world, ai_ring, transition_queue, &|k| g.entity_of(k)).map_err(|e| format!("[anim] {e}"))?;
            }
            slots(FrameSlot::Animation, &mut AfterOwners { havok, game: &mut *game, ecs: world, player, gameplay, logged: &mut *logged })?;
            // The AI message ring's logging readers (DEPARTURE: all here, not at their own places in the frame; they only log).
            game.ai_ring.drain_logging_readers()?;
            Ok(())
        };
        crate::havok::step(&mut self.havok, &mut self.havok_game, world, &crate::riding::Waters { water: &self.water }, dt, &mut seat_pump).unwrap_or_else(|e| panic!("[havok] {e}"));
        // The lamp rule `FUN_00514250` on the batch the pump scanned (`FUN_00514120`).
        let lamps = self.gameplay.run_lamp_calls(&self.havok, &self.havok_game);
        self.lamp_switches.extend(lamps);
        // The session's clock advances after the snapshot published it (`0x6CECF0`).
        self.session_clock += dt * SESSION_TICKS_PER_SECOND;
        // The explosion pass `0x0052C730` inside the weapon tick (`0x004C9A1D`), after the physics step (`0x004C9888`),
        // then the machines' drain (`0x004C9A2A`), then the ray flush: no step lies between a blast's box query and its rays.
        match self.gameplay.explosion_pass(&self.havok, &mut self.havok_game, &self.water.waterline(), dt) {
            Ok(marks) => marks.into_iter().for_each(|m| self.push_impact(m)),
            Err(e) => self.havok_game.note_unported(format!("[explosion] {e}")),
        }
        self.gameplay.machine_tick(world);
        // The rounds' rays, cast after the step (the flush `0x00408AD0` at `0x004C9BCC`).
        self.gameplay.flush_rays(&crate::havok::WorldRays { world: &self.havok, game: &self.havok_game }, frame).unwrap_or_else(|e| panic!("[weapons] {e}"));
        // Combat impacts → projected decals (bullet holes / scorch / blood) + stash for particle FX.
        // The decal pool + the render impacts are now fed by a real producer (was dead bookkeeping).
        let impacts = self.gameplay.take_impacts();
        for imp in impacts {
            if !self.spawn_impact_decal(&imp) {
                self.render_impacts.push(imp);
            }
        }
        // Reader 6 of the hit ring, after the marks have said which hits they gave a puff.
        self.read_effect_hits();
        self.read_sound_hits();
        self.water.tick(world, dt);
        self.decal.update(dt);
        // The marks on objects go where their nodes are now; one whose object is gone goes with it.
        let gameplay = &self.gameplay;
        let (_, errors) = self.decal.pool.follow(&mut |guid, node| {
            Ok(gameplay.mark_frame(guid, node)?.map(|m| mercs2_core::glam::Mat4::from_cols_array(&m)))
        });
        if let Some(e) = errors.first() {
            if !std::mem::replace(&mut self.mark_frame_reported, true) {
                println!("[decal] a mark on an object stays where it was: {e}");
            }
        }
    }

    /// The cars' frame inputs ([`crate::havok::CarFrameInputs`]): the clock `[0xDFBD84]` the snapshot `0x6CECF0`
    /// publishes, `f32([session + 0x20] / [0x1751874])` (`0x6CEE42`–`0x6CEE47`); with [`Self::car_frame`]'s rows
    /// (taken: one frame's), the player table (entry 0 the followed object) and the frame's seats with the players'
    /// characters (each `Players` record's `+0x20`, the roster's). Without them only the clock. A followed object or
    /// character past 32 bits is an error.
    fn car_inputs(&mut self, player: &mercs2_player::PlayerWorld) -> Result<crate::havok::CarFrameInputs, String> {
        let clock = Some(self.session_clock / SESSION_TICKS_PER_SECOND);
        let Some((seats, followed)) = self.car_frame.take() else {
            return Ok(crate::havok::CarFrameInputs { clock, players: None, seats: None });
        };
        let mut players = [None; crate::havok::CAR_PLAYER_SLOTS];
        if let Some(f) = followed {
            players[0] = Some(u32::try_from(f).map_err(|_| format!("the camera follows 0x{f:X}, which is no 32-bit guid"))?);
        }
        let seats = seats.with_characters(&player.roster.all_characters())?;
        Ok(crate::havok::CarFrameInputs { clock, players: Some(players), seats: Some(seats) })
    }

    /// The frame [`Self::tick`] takes: this runtime's Havok gravity, the hibernation grid's `viewers` (the
    /// table `0x0179C800`) and the RuntimePhysicalLink relation `links`. Its PhysicsActor rows are
    /// [`crate::combat::NoPhysicsActorRows`] until the caller sets [`AwakeActorRows`] on it.
    pub fn frame<'a>(
        &self,
        viewers: [Option<mercs2_core::hibernation::Viewer>; mercs2_core::hibernation::MAX_VIEWERS],
        links: &'a std::cell::RefCell<mercs2_core::RuntimePhysicalLinks>,
    ) -> crate::combat::GameplayFrame<'a> {
        let g = self.havok.world.gravity;
        crate::combat::GameplayFrame { gravity: [g[0], g[1], g[2]], viewers, links, actors: &crate::combat::NoPhysicsActorRows }
    }

    /// The game's world ray over [`Self::havok`] ([`crate::havok::WorldRays`], `0x4157C0`).
    pub fn world_rays(&self) -> crate::havok::WorldRays<'_> {
        crate::havok::WorldRays { world: &self.havok, game: &self.havok_game }
    }

    /// The game's world shape cast over [`Self::havok`] ([`crate::havok::WorldShapeCasts`], `0x414CD0` as the
    /// car's `0x44CE10` calls it).
    pub fn world_shape_casts(&self) -> crate::havok::WorldShapeCasts<'_> {
        crate::havok::WorldShapeCasts { world: &self.havok, links: &self.havok_game.links }
    }

    /// The game's box query over [`Self::havok`] ([`crate::havok::WorldBoxes`], `0x404630`).
    pub fn world_boxes(&mut self) -> crate::havok::WorldBoxes<'_> {
        crate::havok::WorldBoxes { world: &mut self.havok, game: &self.havok_game }
    }

    /// Apply one drain of the streamer's Havok deltas, in order, to the Havok world
    /// ([`crate::havok::HavokGame`]): an insert's bodies queued for the add queue's flush (the next
    /// step's, or the enqueue's own when the queue is full), a removal's bodies taken off the queue
    /// or out of the world at once. A unit put in twice or taken out without being in is an error.
    pub fn apply_havok_ops(&mut self, ops: Vec<crate::game_world::HavokOp>) -> Result<(), String> {
        for op in ops {
            match op {
                crate::game_world::HavokOp::Insert(unit, owner, bodies, at) if owner.type_id == crate::havok::TERRAIN_TYPE => self.havok_game.insert_terrain_unit(&mut self.havok, unit, owner, bodies, at)?,
                crate::game_world::HavokOp::Insert(unit, owner, bodies, at) => self.havok_game.insert_unit(&mut self.havok, unit, owner, bodies, at)?,
                crate::game_world::HavokOp::InsertOwner(unit, build, at) => self.havok_game.insert_owner(&mut self.havok, unit, build, at)?,
                crate::game_world::HavokOp::Remove(unit) => self.havok_game.remove_unit(&mut self.havok, unit)?,
                crate::game_world::HavokOp::Rebuild(unit, guid, insert) => self.havok_game.rebuild_owner(&mut self.havok, guid, unit, |game, havok| {
                    game.remove_unit(havok, unit)?;
                    match insert.map(|op| *op) {
                        None => Ok(()),
                        Some(crate::game_world::HavokOp::Insert(u, owner, bodies, at)) => game.insert_unit(havok, u, owner, bodies, at),
                        Some(crate::game_world::HavokOp::InsertOwner(u, build, at)) => game.insert_owner(havok, u, build, at),
                        Some(_) => Err(format!("unit 0x{unit:X}: a rebuild holds something other than an insert")),
                    }
                })?,
                crate::game_world::HavokOp::LinkEvent(event) => {
                    self.havok_game.post_link_event(&event);
                }
                crate::game_world::HavokOp::ActivateHuman { guid, .. } => {
                    return Err(format!("human 0x{guid:08X}: an activation reached the body drain; human ops are drained with take_human_ops"));
                }
                crate::game_world::HavokOp::RemoveHuman { entity } => {
                    return Err(format!("human entity {entity:?}: a removal reached the body drain; human ops are drained with take_human_ops"));
                }
            }
        }
        Ok(())
    }

    /// The physics manager's work off the rebuild list (`0x403180`, in the frame after the machines' pass put the owners on
    /// it, `0x4077F0`): for each owner the speeds of its old first body are saved, its bodies taken out and made anew from
    /// the enabled nodes ([`crate::game_world::StreamingWorld::rebuild_owner`], `0x4325C0` then `0x431760`). A prop's or a
    /// static's new bodies are the ops it queued, applied here in order; a car's swap in with the owner's teardown
    /// ([`crate::havok::HavokGame::remove_car`], `0x42F340`) and the car the entity now carries
    /// ([`crate::havok::HavokGame::sync_cars`] puts it in the world).
    ///
    /// An owner that fails does not stop the ones behind it; the errors come back together.
    pub fn rebuild_owners(&mut self, sw: &mut crate::game_world::StreamingWorld, world: &mut mercs2_core::World) -> Result<(), String> {
        for_every_owner(self.gameplay.take_rebuild_list(), |guid| {
            let rebuilt = self.rebuild_listed_owner(sw, world, guid);
            // The ops an owner queued before it failed are applied too.
            let applied = self.apply_havok_ops(sw.take_havok_ops());
            self.havok_game.flush(&mut self.havok);
            match (rebuilt, applied) {
                (Err(a), Err(b)) => Err(format!("{a}; {b}")),
                (a, b) => a.and(b),
            }
        })
    }

    /// One owner of the rebuild list: the streamer's build, and a car's swap.
    fn rebuild_listed_owner(&mut self, sw: &mut crate::game_world::StreamingWorld, world: &mut mercs2_core::World, guid: u32) -> Result<(), String> {
        let rebuilt = {
            let (havok, game) = (&self.havok, &self.havok_game);
            sw.rebuild_owner(world, guid, &|unit| game.owner_motion(havok, guid, unit))?
        };
        let Some((e, built)) = rebuilt else { return Ok(()) };
        self.havok_game.rebuild_owner(&mut self.havok, guid, crate::game_world::prop_key(guid), |game, havok| {
            if game.car(guid).is_some() {
                game.remove_car(havok, guid)?;
            }
            world.insert_one(e, built).map_err(|err| format!("rebuild of 0x{guid:08X}: {err}"))?;
            game.sync_cars(world, havok)
        })
    }

    /// Apply one step's collision ops (the streamer's wakes and hibernates of unit triangles) to the fleet's broadphase, the
    /// one the player, vehicles, camera and weapons read: an insert puts the unit's triangles in, a removal takes them out,
    /// incrementally. Returns the inserts, the removals and the triangles touched, for the game's per-delta line.
    pub fn apply_collision_ops(&mut self, ops: &[crate::game_world::CollisionOp]) -> (usize, usize, usize) {
        let (mut ins, mut rem, mut touched) = (0usize, 0usize, 0usize);
        let phys = self.gameplay.physics_mut();
        for op in ops {
            match op {
                crate::game_world::CollisionOp::Insert(key, tris) => {
                    ins += 1;
                    touched += tris.len();
                    phys.insert_unit(*key, tris);
                }
                crate::game_world::CollisionOp::Remove(key) => {
                    rem += 1;
                    phys.remove_unit(*key);
                }
            }
        }
        (ins, rem, touched)
    }

    /// The gameplay camera's human view over the Havok world: the hero's followed actor and owner links, the casts that
    /// ignore the hero, then the camera's water timers from this runtime's waterline. What the world could not answer (the camera then
    /// stands where its pose puts it, the hero then is no body in its way, `0x713A8E`) is noted once by name.
    pub fn follow_hero(&mut self, camera: &mut crate::human_camera::HumanCamera, target: &crate::human_camera::HumanCameraTarget, hero: u32, dt: f32) -> crate::human_camera::HumanView {
        let mut faults = Vec::new();
        let links = self.havok_game.links.owner_links(hero);
        let actor = crate::camera::followed_of(&self.havok, &self.havok_game, links).unwrap_or_else(|e| {
            faults.push(e);
            None
        });
        let ignore = [hero];
        let human_view = {
            let mut casts = crate::camera::HavokCameraCasts::new(&mut self.havok, &self.havok_game, crate::camera::MASK_HUMAN, &ignore, links);
            camera.update(target, &mut casts, actor.as_ref(), dt)
        };
        faults.extend(camera.fault.take());
        let water = self.water.waterline();
        faults.extend(camera.collision.time_water(human_view.eye, &|p| water.query_480440(p, 0), dt).err());
        for e in faults {
            self.havok_game.note_unported(format!("0x713A40: the human camera over 0x{hero:08X}: {e}"));
        }
        human_view
    }

    /// The ragdoll camera over the fallen `hero`, his entity at `at`: its pose, its collision (mask `0x715D00`, pulled towards the first
    /// point of his bodies it sees, `0x713C28`; towards 1.5 m above him while his ragdoll has not started), and the water timers.
    pub fn follow_fallen_hero(&mut self, camera: &mut crate::human_camera::RagdollCamera, at: mercs2_core::glam::Vec3, hero: u32, dt: f32) -> (mercs2_core::glam::Mat4, f32) {
        use crate::physics::hkp::broadphase::BroadphaseHandle;
        let pose = camera.pose(at, dt);
        let body = matches!(self.havok_game.links.owner_links(hero).first(), Some(BroadphaseHandle::Entity(_)));
        let ignore = [hero];
        let follows = crate::camera::Followed { mask: crate::camera::MASK_VEHICLE, ignore: &ignore, body };
        let water = self.water.waterline();
        let collided = crate::camera::collide_pose(&mut camera.collision, &mut self.havok, &self.havok_game, follows, &pose, &|p| water.query_480440(p, 0), dt);
        collided.unwrap_or_else(|e| {
            self.havok_game.note_unported(format!("0x713A40: the ragdoll camera over 0x{hero:08X}: {e}"));
            (mercs2_core::glam::Mat4::look_to_lh(pose.eye, pose.forward, mercs2_core::glam::Vec3::Y), crate::camera::NEAR_PLANE)
        })
    }

    /// One drain of the human ops `ops` the streaming world `stream` queued ([`crate::locomotion::apply_human_ops`]), each
    /// rider's seat read from the script host's seat map now, the streaming world borrowed by each read as it runs (the
    /// soldier node's build, [`crate::game_world::StreamingWorld::soldier_node`], borrows it mutably; its Players test is
    /// the guid among the roster's characters); then the drain's line, the unported listeners its completes went past (each
    /// logged once, `logged`), and, for the character the local player possesses, what its HumanAnimationSystem complete
    /// found of its `RuntimeInventory`.
    pub fn drain_human_ops(
        &mut self,
        host: &RefCell<crate::script_host::GameScriptHost>,
        guids: &RefCell<mercs2_core::GuidMap>,
        world: &RefCell<mercs2_core::World>,
        stream: &RefCell<crate::game_world::StreamingWorld>,
        ops: Vec<crate::game_world::HavokOp>,
        logged: &mut std::collections::BTreeSet<u32>,
    ) {
        if ops.is_empty() {
            return;
        }
        let n = {
            // The host is borrowed one read at a time: the EquipmentLink complete borrows it mutably (its loadout host).
            let rng = host.borrow().game_rng();
            let mut rng = rng.borrow_mut();
            let inputs_of = |ecs: &mercs2_core::World, guid| crate::locomotion::agent_inputs(ecs, &guids.borrow(), &stream.borrow(), guid);
            let mut soldier = |ecs: &mercs2_core::World, at: crate::spawn::SoldierAt, rng: &mut mercs2_core::random::Lcg, rt_flags: &mut u16| {
                let is_player = host.borrow().player().roster.iter().any(|p| p.character == u64::from(at.guid));
                stream.borrow_mut().soldier_node(ecs, at, is_player, rng, rt_flags)
            };
            let hsm_of = |guid: u32| stream.borrow().hsm_creation(guid);
            let mut equipment = |ecs: &mut mercs2_core::World, holder: mercs2_core::Entity| host.borrow_mut().equipment_link_complete(ecs, holder);
            crate::locomotion::apply_human_ops(
                &mut world.borrow_mut(),
                &mut self.havok_game,
                &mut self.havok,
                &mut self.ai.borrow_mut(),
                ops,
                &mut |guid| Ok(stream.borrow().riding_of(guid)),
                &|guid| crate::riding::seated_in(&host.borrow(), guid),
                &mut crate::locomotion::AgentWorld { rng: &mut rng, inputs_of: &inputs_of, soldier: Some(&mut soldier), hsm_of: Some(&hsm_of), equipment: Some(&mut equipment) },
            )
            .unwrap_or_else(|e| panic!("[npc] {e}"))
        };
        if n.activated + n.seated_with_ai + n.pending + n.removed > 0 {
            println!("[npc] humans activated {} ({} seated with Ai, {} pending full agent), removed {}", n.activated, n.seated_with_ai, n.pending, n.removed);
        }
        // The ObjectScript listener (89) follows EquipmentLink's in a human's complete: its OnActivate is queued now,
        // after the listeners the drain ran before it.
        for &guid in &n.object_scripts {
            stream.borrow_mut().queue_object_script_activate(guid);
        }
        for &(guid, template, listener) in &n.unported {
            crate::locomotion::log_unported_listener(guid, template, listener, logged);
        }
        let hero = host.borrow().player().roster.local().map(|p| p.character).filter(|&c| c != 0);
        for &(guid, held) in &n.idx42_inventory {
            if hero == Some(u64::from(guid)) {
                let read = match held {
                    None => "none".to_string(),
                    Some(None) => "+0 = 0".to_string(),
                    Some(Some(e)) => format!("+0 = {e:?}"),
                };
                println!("[npc] hero 0x{guid:08X} idx42: RuntimeInventory {read}");
            }
        }
    }

    /// The fleet's game step over the frame's host: the cars' seats and the followed object ([`Self::car_frame`]), the
    /// frame's gameplay inputs (the hibernation viewers, the RuntimePhysicalLink relation and the awake actors), then
    /// [`Self::tick`] and the fire path's posts into the script host. `stream` is `None` on a boot without a streaming world.
    pub fn step_gameplay(&mut self, world: &RefCell<mercs2_core::World>, host: &RefCell<crate::script_host::GameScriptHost>, stream: Option<&RefCell<crate::game_world::StreamingWorld>>, guids: &Rc<RefCell<mercs2_core::GuidMap>>, dt: f32) {
        let mut host = host.borrow_mut();
        let mut melee_camera: Vec<[u32; 9]> = Vec::new();
        {
            let viewers = match stream {
                Some(sw) => sw.borrow().hibernation_viewers(),
                None => [None; mercs2_core::hibernation::MAX_VIEWERS],
            };
            let links = host.physical_links();
            let seats = stream.map_or_else(crate::havok::ScriptSeats::default, |sw| crate::havok::ScriptSeats::of_stream(&sw.borrow()));
            self.car_frame(seats, host.hero_seat().map(|(v, _)| v).or_else(|| host.local_character()));
            let actors = AwakeActorRows(guids.clone());
            let mut frame = self.frame(viewers, &links);
            frame.actors = &actors;
            // The damage flags the scripts set ride on the entities the applier reads (`Object.SetInvincible` / `SetUnkillable`).
            host.sync_damage_flags(&mut world.borrow_mut());
            let host: &crate::script_host::GameScriptHost = &host;
            // The melee object's tick in the master tick's slot `0x4C98E4`, the animation pass's `0x694070` in `0x4C9939`.
            let mut slots = |slot: FrameSlot, c: &mut AfterOwners<'_>| {
                match slot {
                    FrameSlot::Melee => melee_tick(c, host, stream, &guids.borrow(), &mut melee_camera),
                    FrameSlot::Animation => animation_slot(c, stream, guids, dt),
                }
                Ok(())
            };
            self.tick(&mut world.borrow_mut(), &mut host.player_mut(), &frame, dt, &mut slots);
        }
        // The melee's camera posts (`0x4BDC60` at `0x4CE552`, in the master tick's `0x4C98E4`) come before the fire path's
        // (the weapon tick `0x4C9A1D`) in the camera message ring `0x011C2B68`.
        for c in melee_camera {
            host.post_camera(camera_post(c));
        }
        // The kill handler's posts to the object-death queue `0x011BA250`, taken by the event walk in the next pump.
        for record in self.gameplay.take_object_deaths() {
            host.post_object_death(record);
        }
        for m in self.gameplay.take_damage_seen() {
            host.post_damage_seen(m);
        }
        // The kill handler's OnDeath script calls (`0x5246E9`) for the objects that have an ObjectScript.
        for guid in self.gameplay.take_object_script_deaths() {
            if let Some(sw) = stream {
                sw.borrow_mut().queue_object_script_death(guid);
            }
        }
        // The fire path's posts this step (the mapper's and the weapon driver's): the weapon event queue `0x01271990`
        // and the camera message ring `0x011C2B68` are the script host's.
        let (events, camera) = self.gameplay.take_fire_posts();
        for e in events {
            host.post_weapon_event(e);
        }
        for c in camera {
            host.post_camera(camera_post(c));
        }
    }

    /// Register a hit produced outside the ECS combat tick — the local hero firing their weapon (the
    /// player is a controller, not a `WeaponStatsStandIn` ECS entity). Spawns the impact's decal and stashes
    /// it for the particle burst, exactly as [`tick`](Self::tick) handles the combat-system impacts.
    pub fn push_impact(&mut self, imp: crate::combat::Impact) {
        if !self.spawn_impact_decal(&imp) {
            self.render_impacts.push(imp);
        }
    }

    /// Drain the combat impacts recorded this frame so the render layer can emit a particle burst at
    /// each (the FX sink lives on the `Scene`). Drain-then-clear.
    pub fn take_render_impacts(&mut self) -> Vec<crate::combat::Impact> {
        std::mem::take(&mut self.render_impacts)
    }

    /// Feed the ambient-population content from a world block: read its `PopulationSimpleSpawner` COMP
    /// and register each authored spawner instance into the population manager (Task B). The base layer
    /// (`layers_static`) plus any streamed `vz_state_*` overlays each carry their own spawners; call
    /// this once per loaded block, after [`set_population_data`](Self::set_population_data). Returns how
    /// many spawners were registered (0 if the block has none); an error when a spawner names no
    /// `PopulationList` or no `SpawnerWeightTypeEnum` value.
    pub fn load_population_spawners(&mut self, block: &[u8]) -> Result<usize, String> {
        crate::worldutil::register_population_spawners(block, &mut self.population.borrow_mut())
    }

    /// Advance the population system one fixed step and hand back the units its spawners chose. `focus`
    /// is the camera/player anchor the death-distance gate measures against; `next` is the game's random
    /// draw (`Lcg::next_draw` of the shared game random state); `owner_health(world, owner)` is a
    /// spawner owner's health fraction for the `Health*` unit rules. The population builds no entity:
    /// the caller passes each unit to the spawn worker the exe calls directly (`FUN_006746D0` at
    /// `0x4E42EC`, [`crate::game_world::StreamingWorld::spawn_unit`] with
    /// [`crate::game_world::POPULATION_SPAWN_FLAGS`]), then its `OnUnitSpawned` activation
    /// ([`crate::game_world::StreamingWorld::on_unit_spawned`]). Retired entities are despawned. Idle
    /// until spawners are registered.
    pub fn tick_population(
        &mut self,
        world: &mut World,
        dt: f32,
        focus: Vec3,
        next: &mut dyn FnMut() -> u32,
        owner_health: &dyn Fn(&World, u32) -> f32,
    ) -> Vec<crate::population::UnitSpawn> {
        let time = mercs2_core::Time { dt, ..mercs2_core::Time::default() };
        let (requests, retired) = {
            let mut population = self.population.borrow_mut();
            population.tick(world, &time, &[focus], next, owner_health);
            (population.take_requests(), population.take_retired())
        };
        for e in retired {
            // A human's physics actor leaves the Havok world first (`crate::locomotion::remove_human`).
            if world.get::<&mercs2_physics::hkp::character::HumanPhysicsActor>(e).is_ok() {
                crate::locomotion::remove_human(world, &mut self.havok_game, &mut self.havok, e).unwrap_or_else(|err| panic!("[pop] retire {e:?}: {err}"));
            }
            let _ = world.despawn(e);
        }
        if !requests.is_empty() {
            let (mut pmin, mut pmax) = ([f32::MAX; 3], [f32::MIN; 3]);
            for req in &requests {
                let tp = req.transform.translation.to_array();
                for c in 0..3 {
                    pmin[c] = pmin[c].min(tp[c]);
                    pmax[c] = pmax[c].max(tp[c]);
                }
            }
            self.pop_spawned_total += requests.len() as u32;
            println!(
                "[pop] chose {} ambient at X[{:.0},{:.0}] Y[{:.0},{:.0}] Z[{:.0},{:.0}] (session total {}); focus=({:.0},{:.0},{:.0})",
                requests.len(), pmin[0], pmax[0], pmin[1], pmax[1], pmin[2], pmax[2], self.pop_spawned_total, focus.x, focus.y, focus.z
            );
        }
        requests
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_core::Transform;

    /// `FUN_004E3DD0`'s whole-object owner health: `cur / max` clamped; 0 for no owner, no `Health`, or
    /// a `max` under `1e-4`.
    #[test]
    fn spawner_owner_health_follows_the_retail_rule() {
        let mut world = World::new();
        let half = world.spawn((mercs2_core::Health { cur: 30.0, max: 60.0 },));
        let over = world.spawn((mercs2_core::Health { cur: 90.0, max: 60.0 },));
        let tiny = world.spawn((mercs2_core::Health { cur: 1.0, max: 5e-5 },));
        let bare = world.spawn((Transform::default(),));
        assert_eq!(spawner_owner_health(&world, Some(half)), 0.5);
        assert_eq!(spawner_owner_health(&world, Some(over)), 1.0);
        assert_eq!(spawner_owner_health(&world, Some(tiny)), 0.0);
        assert_eq!(spawner_owner_health(&world, Some(bare)), 0.0);
        assert_eq!(spawner_owner_health(&world, None), 0.0);
    }

    /// Each combat `ImpactKind` maps to its `decaltable` decal (the producer→pool wire that fills the
    /// previously-empty decal pool).
    #[test]
    fn impact_kinds_map_to_their_decals() {
        use crate::combat::ImpactKind;
        use crate::decal::DecalType;
        assert_eq!(impact_decal_type(ImpactKind::Bullet), DecalType::BulletHole);
        assert_eq!(impact_decal_type(ImpactKind::Blood), DecalType::Blood);
        // perp is a unit vector orthogonal to the surface normal.
        let t = perp(Vec3::Y);
        assert!((t.length() - 1.0).abs() < 1e-3 && t.dot(Vec3::Y).abs() < 1e-3);
    }

    /// The rebuild list's loop (`0x403416`..`0x4034C5`): an owner that fails does not drop the ones behind it, and each
    /// error comes back.
    #[test]
    fn a_failed_rebuild_does_not_drop_the_owners_behind_it() {
        let mut seen = Vec::new();
        let result = super::for_every_owner(vec![1, 2, 3, 4], |guid| {
            seen.push(guid);
            if guid % 2 == 0 {
                Ok(())
            } else {
                Err(format!("owner {guid}"))
            }
        });
        assert_eq!(seen, [1, 2, 3, 4]);
        assert_eq!(result, Err("owner 1; owner 3".to_string()));
    }

    /// A player's bullet (fed via `push_impact`) that hit no object (the ground) leaves no mark and no port puff: its surface
    /// is not read, so nothing is shown.
    #[test]
    fn a_ground_bullet_shows_nothing() {
        let audio = Rc::new(RefCell::new(AudioEngine::default()));
        let mut rt = GameRuntime::new(audio, Rc::new(RefCell::new(crate::ai::AiWorld::new())), Rc::new(RefCell::new(crate::population::PopulationWorld::new())), Rc::new(RefCell::new(mercs2_core::GuidMap::new())));
        let hit = Vec3::new(2.0, 1.0, 5.0);
        rt.push_impact(crate::combat::Impact::from_hit(hit, Vec3::ZERO, Vec3::Z, false));
        assert!(rt.take_render_impacts().is_empty(), "a ground bullet has no port puff");
        assert_eq!(rt.decal.pool.live_count(), 0, "and no mark");
    }

    /// The decal pool ages through `GameRuntime::tick` (proving `decal.update` is wired into the
    /// per-frame update): a spawned decal survives a short step and stays live.
    #[test]
    fn tick_ages_the_decal_pool() {
        let audio = Rc::new(RefCell::new(AudioEngine::default()));
        let mut rt = GameRuntime::new(audio, Rc::new(RefCell::new(crate::ai::AiWorld::new())), Rc::new(RefCell::new(crate::population::PopulationWorld::new())), Rc::new(RefCell::new(mercs2_core::GuidMap::new())));
        rt.decal.spawn(crate::decal::DecalType::BulletHole, Vec3::new(1.0, 0.0, 0.0), Vec3::Y, Vec3::X);
        assert_eq!(rt.decal.pool.live_count(), 1);

        let mut world = World::new();
        let links = std::cell::RefCell::new(mercs2_core::RuntimePhysicalLinks::new());
        let frame = rt.frame([None; mercs2_core::hibernation::MAX_VIEWERS], &links);
        rt.tick(&mut world, &mut mercs2_player::PlayerWorld::new(), &frame, 1.0 / 60.0, &mut |_: FrameSlot, _: &mut AfterOwners<'_>| Ok(())); // decal.update runs inside tick
        assert_eq!(rt.decal.pool.live_count(), 1, "a fresh decal survives a short tick");
    }

    /// "Guerilla Starter 01" (`0x8000818F`), a car and the list (`Simple`) the test spawners draw from.
    const PERSON: u32 = 0x8000_818F;
    const CAR: u32 = 0x8000_4F44;
    const LIST: u32 = 0x8000_0100;

    /// A runtime whose population draws from one list of `entries`, CAR its one vehicle unit.
    fn population_runtime(entries: &[(u32, i32)]) -> GameRuntime {
        use crate::game_world::PopulationData;
        use mercs2_formats::unit_list::UnitListEntry;
        let audio = Rc::new(RefCell::new(AudioEngine::default()));
        let mut rt = GameRuntime::new(audio, Rc::new(RefCell::new(crate::ai::AiWorld::new())), Rc::new(RefCell::new(crate::population::PopulationWorld::new())), Rc::new(RefCell::new(mercs2_core::GuidMap::new())));
        let list = entries.iter().map(|&(unit, weight)| UnitListEntry { unit, weight }).collect();
        rt.set_population_data(PopulationData {
            catalog: crate::population::UnitCatalog::new(
                std::collections::BTreeMap::from([(LIST, list)]),
                std::collections::BTreeSet::from([CAR]),
            )
            .unwrap(),
            bundles: Default::default(),
        });
        rt
    }

    /// A spawner at `at` that fires on the first 1 s tick, drawing from LIST.
    fn list_spawner(at: Vec3) -> crate::population::SimpleSpawner {
        use crate::population::{SimpleSpawner, SpawnerFamily, UnitChoice};
        SimpleSpawner {
            interval: 1.0,
            countdown: 1.0,
            reload: 1.0,
            choice: UnitChoice { owner: 0x8000_0F00, unit_list: LIST, weighting: 1 },
            family: SpawnerFamily::Window,
            transform: Transform::from_translation(at),
            ..SimpleSpawner::default()
        }
    }

    fn tick(rt: &mut GameRuntime, world: &mut World) -> Vec<crate::population::UnitSpawn> {
        rt.tick_population(world, 1.0, Vec3::ZERO, &mut || 0, &|_, _| 1.0) // dt 1.0 crosses the interval
    }

    /// A registered population spawner fires through `tick_population` and its list chooses the unit;
    /// the population hands the unit back at the spawner's transform and builds no entity — the spawn
    /// worker `FUN_006746D0` does (`0x4E42EC`).
    #[test]
    fn tick_population_hands_back_the_chosen_unit_and_builds_nothing() {
        for unit in [PERSON, CAR] {
            let mut rt = population_runtime(&[(unit, 1)]);
            rt.population.borrow_mut().spawners.register(list_spawner(Vec3::new(10.0, 0.0, 0.0))).unwrap();
            let mut world = World::new();
            let chosen = tick(&mut rt, &mut world);
            assert_eq!(chosen.iter().map(|s| (s.template, s.transform.translation)).collect::<Vec<_>>(), vec![(unit, Vec3::new(10.0, 0.0, 0.0))]);
            assert_eq!(world.len(), 0, "the population builds no entity");
        }
    }

}
