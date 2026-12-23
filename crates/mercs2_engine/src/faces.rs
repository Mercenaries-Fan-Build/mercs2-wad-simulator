//! The running game's faces: the parsed FaceFX assets and one face component (`vtable 0xBCD970`,
//! [`mercs2_anim::facefx_component`]) per speaking human.
//!
//! The state is one [`Faces`] in the ECS world. The assets are `Arc`s; [`mercs2_anim`]'s actor and component borrow
//! them, so what a component keeps between uses is held here without the borrows, and each use lends the pair out of
//! it ([`ActorState::lend`]).
//!
//! | The game | Here |
//! |---|---|
//! | `Animation.BindFaceAnimSet` `0x5ADA90`, `UnbindFaceAnimSet` `0x5ADC10` | [`Faces::bind`], [`Faces::unbind`] |
//! | a message record to the component, slot 10 `0x687890` | [`Faces::message`] |
//! | the component's update, slot 2 `0x686C60` | [`tick`] |
//! | the component's pose, slot 5 `0x686CE0` | [`posing`], [`write_current`] |
//!
//! A component is made at its first message rather than with the human's controller (`0x684E4B`): one that has had no
//! message writes no pose, and the first message but a stop sets its face time to 0.
//!
//! A line's end does not stop the player (`0x728EC0` ends a play only at a negative anim time, and the component hands it
//! the face time): until a stop message or the next line, the face holds the actor's pose with every curve at nothing.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mercs2_anim::facefx::{player_state, FaceRig, FxPlayer};
use mercs2_anim::facefx_actor::{FxActorInstance, FxActorRuntime, UserValue};
use mercs2_anim::facefx_component::{FaceActor, FaceComponent, FACE_STOP};
use mercs2_anim::facefx_graph::FaceGraphState;
use mercs2_anim::graph::BoneTable;
use mercs2_anim::pose::HkaPose;
use mercs2_core::{GuidMap, World};
use mercs2_formats::facefx::{parse_actor_container, parse_animset_container, Actor, AnimSet};
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::types::{TYPE_HASH_FACEFX_ACTOR, TYPE_HASH_FACEFX_ANIMSET};

use crate::asset::AssetSource;
use crate::spawn::{CivSkeleton, HumanAnimationControllerNEW};

/// What a component's player holds between uses: [`FxPlayer`] without its two references.
struct PlayerState {
    group_name: String,
    anim_name: String,
    playing: bool,
    start: f64,
    time20: f64,
    time28: f64,
    anim_time: f32,
    lead_in: f32,
    started: bool,
    looping: bool,
    flag3a: bool,
    state: i32,
}

/// One human's component between uses: [`FaceComponent`] without its references.
struct Face {
    guid: u32,
    active: bool,
    player: PlayerState,
    nodes: Vec<(usize, f32)>,
    user_values: Vec<UserValue>,
    /// `+0x80`; made at the first pose, from the skeleton the human is posed on.
    bone_map: Option<Vec<i32>>,
    time: f32,
    model: u32,
}

/// One actor: what its components share, and those components in the order they were made.
pub struct ActorState {
    actor: Arc<Actor>,
    /// `None` only while lent.
    words: Option<(FaceRig, FaceGraphState)>,
    /// The sets bound to the actor, in the order of its added list (`actor+0x68`).
    added: Vec<Arc<AnimSet>>,
    user_nodes: Vec<usize>,
    faces: Vec<Face>,
}

impl ActorState {
    fn new(actor: Arc<Actor>) -> Result<ActorState, String> {
        let words = (FaceRig::new(&actor)?, FaceGraphState::new(&actor));
        Ok(ActorState { actor, words: Some(words), added: Vec::new(), user_nodes: Vec::new(), faces: Vec::new() })
    }

    /// The actor and the components at `which` (indices into this actor's list) as [`mercs2_anim`] has them, for one
    /// call of `f`, which finds them in the order of `which`, registered under those positions. What `f` leaves in
    /// them is kept. `None` when the actor is already lent.
    fn lend<R>(&mut self, which: &[usize], f: impl for<'a> FnOnce(&mut FaceActor<'a>, &mut [FaceComponent<'a>]) -> R) -> Option<R> {
        let actor = Arc::clone(&self.actor);
        let sets = self.added.clone();
        let (rig, graph) = self.words.take()?;
        let mut runtime = FxActorRuntime::new(&actor);
        runtime.added_groups = sets.iter().map(|s| &s.group).collect();
        runtime.user_nodes = std::mem::take(&mut self.user_nodes);
        runtime.instances = (0..which.len()).collect();
        let mut lent = FaceActor { runtime, rig, graph };
        let mut components: Vec<FaceComponent<'_>> = which
            .iter()
            .map(|&i| {
                let face = &mut self.faces[i];
                let p = &face.player;
                let mut player = FxPlayer::new();
                player.actor = Some(&actor);
                player.anim = p
                    .playing
                    .then(|| FxPlayer::find_anim(&actor, lent.runtime.added_groups.iter().copied(), &p.anim_name, &p.group_name))
                    .flatten();
                player.group_name = p.group_name.clone();
                player.anim_name = p.anim_name.clone();
                (player.start, player.time20, player.time28) = (p.start, p.time20, p.time28);
                (player.anim_time, player.lead_in) = (p.anim_time, p.lead_in);
                (player.started, player.looping, player.flag3a, player.state) = (p.started, p.looping, p.flag3a, p.state);
                let mut c = FaceComponent::without_actor();
                c.instance = FxActorInstance {
                    actor: Some(&actor),
                    active: face.active,
                    player,
                    nodes: std::mem::take(&mut face.nodes),
                    user_values: std::mem::take(&mut face.user_values),
                };
                c.bone_map = face.bone_map.clone().unwrap_or_default();
                (c.time, c.model) = (face.time, face.model);
                c
            })
            .collect();
        let out = f(&mut lent, &mut components);
        for (c, &i) in components.into_iter().zip(which) {
            let face = &mut self.faces[i];
            let p = c.instance.player;
            face.active = c.instance.active;
            face.player = PlayerState {
                playing: p.anim.is_some(),
                group_name: p.group_name,
                anim_name: p.anim_name,
                start: p.start,
                time20: p.time20,
                time28: p.time28,
                anim_time: p.anim_time,
                lead_in: p.lead_in,
                started: p.started,
                looping: p.looping,
                flag3a: p.flag3a,
                state: p.state,
            };
            (face.nodes, face.user_values) = (c.instance.nodes, c.instance.user_values);
            (face.time, face.model) = (c.time, c.model);
        }
        self.user_nodes = lent.runtime.user_nodes;
        self.words = Some((lent.rig, lent.graph));
        Some(out)
    }

    fn at(&self, guid: u32) -> Option<usize> {
        self.faces.iter().position(|f| f.guid == guid)
    }

    /// Makes `guid`'s component (the constructor `0x686A60`: the instance takes the actor, `0x7274C0`).
    fn add_face(&mut self, guid: u32) {
        let mut runtime = FxActorRuntime::new(&self.actor);
        runtime.user_nodes = self.user_nodes.clone();
        let mut c = FaceComponent::without_actor();
        c.instance.set_actor(self.faces.len(), &self.actor, &mut runtime);
        let p = &c.instance.player;
        let face = Face {
            guid,
            active: false,
            player: PlayerState {
                group_name: String::new(),
                anim_name: String::new(),
                playing: false,
                start: p.start,
                time20: p.time20,
                time28: p.time28,
                anim_time: p.anim_time,
                lead_in: p.lead_in,
                started: p.started,
                looping: p.looping,
                flag3a: p.flag3a,
                state: p.state,
            },
            nodes: std::mem::take(&mut c.instance.nodes),
            user_values: std::mem::take(&mut c.instance.user_values),
            bone_map: None,
            time: c.time,
            model: c.model,
        };
        self.faces.push(face);
    }
}

/// The game's face state, one per world ([`with`]).
#[derive(Default)]
pub struct Faces {
    /// By the `facefxactor` asset's name hash.
    actors: HashMap<u32, ActorState>,
    /// The parsed `facefxanimationset` assets, by name hash.
    sets: HashMap<u32, Arc<AnimSet>>,
    /// Each template key's `FaceFXActor` ([`mercs2_formats::mixr::KitTemplate::face_actor`]); `None` until read.
    templates: Option<HashMap<u32, u32>>,
    said: HashSet<String>,
}

/// Runs `f` on the world's [`Faces`]; `None` when the world has none yet.
pub fn with<R>(world: &World, f: impl FnOnce(&mut Faces) -> R) -> Option<R> {
    let mut query = world.query::<&mut Faces>();
    let out = query.iter().next().map(f);
    out
}

/// [`with`], making the world's [`Faces`] first when it has none.
pub fn with_new<R>(world: &RefCell<World>, f: impl FnOnce(&mut Faces) -> R) -> Option<R> {
    if with(&world.borrow(), |_| ()).is_none() {
        world.borrow_mut().spawn((Faces::default(),));
    }
    with(&world.borrow(), f)
}

/// The human `guid` holds a controller: only those have a face component (`0x684CB0`).
fn has_controller(world: &World, guid: u32) -> bool {
    world.query::<&HumanAnimationControllerNEW>().iter().any(|c| c.guid == guid)
}

/// What the script host lends the entry points below: its world, its GUID map and the archives it reads assets from.
/// Each is `None` before the host has it; a face is then left as it is.
#[derive(Clone, Copy)]
pub struct Host<'a> {
    pub world: Option<&'a RefCell<World>>,
    pub guids: &'a RefCell<GuidMap>,
    pub assets: Option<&'a RefCell<AssetSource>>,
}

impl<'a> Host<'a> {
    /// The world's [`Faces`] and the archives, for `f`; a failed read is said once and answers `R::default()`.
    fn run<R: Default>(&self, f: impl FnOnce(&mut Faces, &mut AssetSource) -> Result<R, String>) -> R {
        let (Some(world), Some(assets)) = (self.world, self.assets) else {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| println!("[face] no world or no asset archives attached: no face moves"));
            return R::default();
        };
        with_new(world, |faces| {
            f(faces, &mut assets.borrow_mut()).unwrap_or_else(|e| {
                faces.say(e);
                R::default()
            })
        })
        .unwrap_or_default()
    }

    fn template_of(&self, guid: u32) -> Option<u32> {
        self.guids.borrow().scene(guid).map(|r| r.template)
    }

    /// The message `id` for the face component of `guid` (`0x515E90`'s record, then slot 10 `0x687890`). A guid with
    /// no controller, or whose template names no `FaceFXActor`, has no component, and nothing happens.
    pub fn message(&self, guid: u64, id: u32) {
        let (Ok(guid), Some(world)) = (u32::try_from(guid), self.world) else { return };
        if !has_controller(&world.borrow(), guid) {
            return;
        }
        let Some(template) = self.template_of(guid) else { return };
        self.run(|faces, assets| {
            let Some(actor) = faces.actor_of_template(assets, template)? else { return Ok(()) };
            if faces.load_actor(assets, actor)? {
                faces.message(guid, actor, id);
            }
            Ok(())
        })
    }

    /// `Animation.BindFaceAnimSet(guid, set)` (`0x5ADA90`, `bind`) and `UnbindFaceAnimSet(guid, set)` (`0x5ADC10`):
    /// false unless both the template's actor and the set load; then the set goes on, or off, that actor's added list.
    pub fn bind(&self, guid: u64, set: &str, bind: bool) -> bool {
        let Some(template) = u32::try_from(guid).ok().and_then(|g| self.template_of(g)) else { return false };
        self.run(|faces, assets| {
            let Some(actor) = faces.actor_of_template(assets, template)? else { return Ok(false) };
            if !faces.load_actor(assets, actor)? {
                return Ok(false);
            }
            let Some(set) = faces.load_set(assets, set)? else { return Ok(false) };
            if bind {
                faces.bind(actor, set);
            } else {
                faces.unbind(actor, &set);
            }
            Ok(true)
        })
    }

    /// `Pg.LoadAsset` / `Pg.UnloadAsset` of a `facefxanimationset` or a `facefxactor`; any other type is not this
    /// call's.
    pub fn load_asset(&self, name: &str, type_name: &str, load: bool) {
        if type_name.eq_ignore_ascii_case("facefxanimationset") {
            self.run(|faces, assets| {
                if load {
                    faces.load_set(assets, name)?;
                } else {
                    faces.unload_set(name);
                }
                Ok(())
            })
        } else if type_name.eq_ignore_ascii_case("facefxactor") && load {
            self.run(|faces, assets| faces.load_actor(assets, pandemic_hash_m2(name)).map(|_| ()))
        }
    }

    /// The voice manager's line start (`0x5157B0`) under `VO.SetCinematicMode`: the line's cue to its speaker's face.
    pub fn line_started(&self, speaker: u64, cue: &str) {
        self.message(speaker, pandemic_hash_m2(cue));
    }

    /// The voice manager's line stop (`0x515943`) under `VO.SetCinematicMode`: [`FACE_STOP`] to the speaker's face.
    pub fn line_stopped(&self, speaker: u64) {
        self.message(speaker, FACE_STOP);
    }

    /// The anim the face of `guid` plays, empty for none.
    pub fn current(&self, guid: u64) -> String {
        let (Ok(guid), Some(world)) = (u32::try_from(guid), self.world) else { return String::new() };
        with(&world.borrow(), |f| f.current(guid)).unwrap_or_default()
    }
}

impl Faces {
    /// One line on the console for `what`, the first time.
    pub fn say(&mut self, what: String) {
        if self.said.insert(what.clone()) {
            println!("[face] {what}");
        }
    }

    /// The `FaceFXActor` of template `template`, reading the templates of `assets`' `worldentity` the first time.
    /// `None` for a template that names none.
    pub fn actor_of_template(&mut self, assets: &mut AssetSource, template: u32) -> Result<Option<u32>, String> {
        if self.templates.is_none() {
            use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
            let we = assets
                .ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)?
                .ok_or("worldentity 0x50075B3B: in no open wad")?;
            let we = WorldEntity::parse(&we).map_err(|e| format!("worldentity: {e}"))?;
            let faces = mercs2_formats::mixr::kit_templates(&we)?.into_iter().filter_map(|t| Some((t.key, t.face_actor?)));
            self.templates = Some(faces.collect());
        }
        Ok(self.templates.as_ref().and_then(|t| t.get(&template).copied()))
    }

    /// Loads the `facefxactor` asset of name hash `actor`. False, with one line, when no open archive holds it.
    pub fn load_actor(&mut self, assets: &mut AssetSource, actor: u32) -> Result<bool, String> {
        if self.actors.contains_key(&actor) {
            return Ok(true);
        }
        let Some(bytes) = assets.resolve(TYPE_HASH_FACEFX_ACTOR, actor)? else {
            self.say(format!("facefxactor 0x{actor:08X} is in no open archive: its faces stay as they are"));
            return Ok(false);
        };
        let parsed = parse_actor_container(&bytes).map_err(|e| format!("facefxactor 0x{actor:08X}: {e}"))?;
        let state = ActorState::new(Arc::new(parsed.root)).map_err(|e| format!("facefxactor 0x{actor:08X}: {e}"))?;
        self.actors.insert(actor, state);
        Ok(true)
    }

    /// Loads the `facefxanimationset` asset `name`. `None`, with one line, when no open archive holds it.
    pub fn load_set(&mut self, assets: &mut AssetSource, name: &str) -> Result<Option<Arc<AnimSet>>, String> {
        let hash = pandemic_hash_m2(name);
        if let Some(set) = self.sets.get(&hash) {
            return Ok(Some(Arc::clone(set)));
        }
        let Some(bytes) = assets.resolve(TYPE_HASH_FACEFX_ANIMSET, hash)? else {
            self.say(format!("facefxanimationset {name:?} is in no open archive: nothing is bound"));
            return Ok(None);
        };
        let set = Arc::new(parse_animset_container(&bytes).map_err(|e| format!("facefxanimationset {name:?}: {e}"))?.root);
        self.sets.insert(hash, Arc::clone(&set));
        Ok(Some(set))
    }

    /// `Pg.UnloadAsset` of a set: the next load reads it again. An actor that has it bound keeps it.
    pub fn unload_set(&mut self, name: &str) {
        self.sets.remove(&pandemic_hash_m2(name));
    }

    /// Adds `set` to the added list of the loaded actor `actor` (`AddAnimGroup` `0x726430`: not when the actor has a
    /// group of that name).
    pub fn bind(&mut self, actor: u32, set: Arc<AnimSet>) {
        let Some(state) = self.actors.get_mut(&actor) else { return };
        let added = {
            let mut runtime = FxActorRuntime::new(&state.actor);
            runtime.added_groups = state.added.iter().map(|s| &s.group).collect();
            runtime.add_anim_group(&set.group)
        };
        if added {
            state.added.push(set);
        }
    }

    /// Takes the set whose group is `set`'s off `actor`'s added list, stopping the components that play it
    /// (`0x7265B0`).
    pub fn unbind(&mut self, actor: u32, set: &AnimSet) {
        let Some(state) = self.actors.get_mut(&actor) else { return };
        let all: Vec<usize> = (0..state.faces.len()).collect();
        let name = set.group.name.as_str();
        if state.lend(&all, |face, components| face.runtime.remove_anim_group(components, name)) == Some(true) {
            state.added.retain(|s| s.group.name != name);
        }
    }

    /// Hands the message `id` to the component of human `guid`, whose template names the loaded actor `actor`,
    /// making the component when the human has none (`0x687890`).
    pub fn message(&mut self, guid: u32, actor: u32, id: u32) {
        let Some(state) = self.actors.get_mut(&actor) else { return };
        if state.at(guid).is_none() {
            state.add_face(guid);
        }
        let Some(i) = state.at(guid) else { return };
        state.lend(&[i], |face, c| c[0].message(face, id));
    }

    fn find(&mut self, guid: u32) -> Option<(&mut ActorState, usize)> {
        self.actors.values_mut().find_map(|a| a.at(guid).map(|i| (a, i)))
    }

    /// Human `guid` has a face component.
    pub fn has_face(&mut self, guid: u32) -> bool {
        self.find(guid).is_some()
    }

    /// The anim `guid`'s component plays, empty for none.
    pub fn current(&mut self, guid: u32) -> String {
        self.find(guid).map_or_else(String::new, |(a, i)| a.faces[i].player.anim_name.clone())
    }

    /// The update (`0x686C60`) of `guid`'s component, when it has one.
    pub fn tick(&mut self, guid: u32, dt: f32, model: u32) {
        if let Some((state, i)) = self.find(guid) {
            state.lend(&[i], |face, c| c[0].tick(face, dt, model));
        }
    }

    /// The destructor's work (`0x686C20`) on `guid`'s component.
    pub fn destroy(&mut self, guid: u32) {
        if let Some((state, i)) = self.find(guid) {
            state.faces.remove(i);
        }
    }

    /// Destroys the components of the humans not in `humans`.
    pub fn retain(&mut self, humans: &HashSet<u32>) {
        for state in self.actors.values_mut() {
            state.faces.retain(|f| humans.contains(&f.guid));
        }
    }
}

thread_local! {
    /// The actor lent to the pose of the human being updated, and its component's place in it.
    static POSING: RefCell<Option<(u32, ActorState, usize)>> = const { RefCell::new(None) };
}

/// Holds one human's face for the poses made while it lives ([`write_current`]).
pub struct Posing<'w>(&'w World);

impl Drop for Posing<'_> {
    fn drop(&mut self) {
        if let Some((actor, state, _)) = POSING.with(|p| p.borrow_mut().take()) {
            with(self.0, |f| f.actors.insert(actor, state));
        }
    }
}

/// Lends the face of human `guid` to the poses of this thread until the answer is dropped. `None` when the human has no
/// component, or one that writes nothing (stopped and not active, `0x686CE0`).
pub fn posing(world: &World, guid: u32) -> Option<Posing<'_>> {
    let lent = with(world, |f| {
        let writes = |face: &Face| face.guid == guid && (face.player.state != player_state::STOPPED || face.active);
        let actor = *f.actors.iter().find(|(_, a)| a.faces.iter().any(writes))?.0;
        let state = f.actors.remove(&actor)?;
        let i = state.at(guid)?;
        Some((actor, state, i))
    })??;
    POSING.with(|p| *p.borrow_mut() = Some(lent));
    Some(Posing(world))
}

/// The pose (`0x686CE0`) of the face [`posing`] holds, over `pose`, a pose of the skeleton `sk` before its model-space
/// sync. Nothing without one.
pub fn write_current(sk: &CivSkeleton, pose: &mut HkaPose) -> Result<(), String> {
    POSING.with(|p| {
        let mut p = p.borrow_mut();
        let Some((_, state, i)) = p.as_mut() else { return Ok(()) };
        let i = *i;
        if state.faces[i].bone_map.is_none() {
            let bones = BoneTable::of_skeleton(&sk.bone_hashes)?;
            state.faces[i].bone_map = Some(FaceComponent::map_bones(&state.actor, &bones));
        }
        state.lend(&[i], |face, c| c[0].write_pose(face, pose)).unwrap_or(Ok(()))
    })
}

#[cfg(all(test, feature = "retail"))]
mod retail_tests {
    use std::rc::Rc;

    use mercs2_core::{PoseRecord, SceneRow};
    use mercs2_formats::types::TYPE_HASH_MODEL;
    use mercs2_script::{EngineHost, ScriptHost};

    use super::*;
    use crate::script_host::GameScriptHost;

    fn angle(a: [f32; 4], b: [f32; 4]) -> f64 {
        let dot: f64 = a.iter().zip(&b).map(|(x, y)| f64::from(*x) * f64::from(*y)).sum();
        2.0 * dot.abs().min(1.0).acos().to_degrees()
    }

    fn distance(a: [f32; 3], b: [f32; 3]) -> f64 {
        a.iter().zip(&b).map(|(x, y)| f64::from(x - y).powi(2)).sum::<f64>().sqrt()
    }

    fn bits(records: &[PoseRecord]) -> Vec<[u32; 8]> {
        records
            .iter()
            .map(|r| {
                let [x, y, z] = r.pos.map(f32::to_bits);
                let [a, b, c, d] = r.quat.map(f32::to_bits);
                [x, y, z, r.counter, a, b, c, d]
            })
            .collect()
    }

    /// The first mission's starter (`WifMissionData.AllCon001.sStarter` = `AllStarter0`, whose actor template is
    /// "Allied Boss (Invincible)") with its contract set (`WifBriefingData.AllCon001.tFaceAnimSets.Starter`) speaks one
    /// shipped line in cinematic mode, cued through the script host: the face stays bit for bit as without a face
    /// component before the line and after a stop, and the jaw and lips move while the line plays.
    #[test]
    fn a_cinematic_line_moves_the_speakers_jaw_and_lips_and_leaves_the_face_at_rest() {
        const TEMPLATE: &str = "Allied Boss (Invincible)";
        const SET: &str = "ALL01_Contract_Briefing_Starter";
        const GUID: u32 = 0x4000_0001;
        const DT: f32 = 1.0 / 30.0;

        let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
        let assets = Rc::new(RefCell::new(AssetSource::discover(&path, &[]).expect("mount the stack")));
        let (key, model) = {
            use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};
            let we = assets.borrow_mut().ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH).unwrap().unwrap();
            let we = WorldEntity::parse(&we).unwrap();
            let t = mercs2_formats::mixr::kit_templates(&we).unwrap();
            let t = t.iter().find(|t| t.name.as_deref() == Some(TEMPLATE)).expect("the starter's template");
            (t.key, t.model)
        };

        // The speaker's skeleton, posed at its reference, as a clip that does not move it would.
        let container = assets.borrow_mut().resolve(TYPE_HASH_MODEL, model).unwrap().expect("the starter's model");
        let hashes = mercs2_formats::render_node::skeleton_bones(&container).unwrap();
        let (parents, reference) = crate::game_world::model_skeleton_reference(&container).unwrap();
        let table = BoneTable::of_skeleton(&hashes).unwrap();
        let rig = crate::mesh::build_indexed_from_container(&container).unwrap().3.rig;
        let skin_jaw = rig.iter().position(|b| b.name_hash == pandemic_hash_m2("bone_jaw")).expect("the skin has a jaw");
        let sk = CivSkeleton::new(hashes.clone(), parents, reference, rig, &table).unwrap();
        // The pose records and the skin palette of one pose of the speaker.
        let draw = |sk: &CivSkeleton| {
            let mut records = vec![PoseRecord { pos: [0.0; 3], counter: 0, quat: [0.0, 0.0, 0.0, 1.0] }; sk.bone_hashes.len()];
            let palette = crate::spawn::civ_palette_of(sk, &mut records, &sk.reference).unwrap();
            let drawn: Vec<[[u32; 4]; 4]> = palette.iter().map(|m| m.map(|row| row.map(f32::to_bits))).collect();
            (records, drawn)
        };
        let (rest, rest_drawn) = draw(&sk);
        assert!(!rest_drawn.is_empty());
        let bone = |name: &str| hashes.iter().position(|&h| h == pandemic_hash_m2(name)).unwrap_or_else(|| panic!("the skeleton has no {name}"));
        let jaw = bone("bone_jaw");
        let lips = [bone("bone_mouth_top_left"), bone("bone_mouth_top_right"), bone("bone_mouth_bottom_left"), bone("bone_mouth_bottom_right")];

        // The host, its world and the speaker: a controller, and a scene row naming the template.
        let world = Rc::new(RefCell::new(World::new()));
        let mut game = GameScriptHost::new("vz");
        game.attach_sound_assets(Rc::clone(&assets));
        game.attach_world(Rc::clone(&world));
        let entity = world.borrow_mut().spawn((HumanAnimationControllerNEW::spawned(GUID, false, None),));
        game.guids().borrow_mut().bind(GUID, entity);
        game.guids().borrow_mut().set_scene(GUID, SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: key, state: 2 });
        for (wave, name) in [(false, "vo_allCon001.english"), (true, "vo_allCon001.english"), (true, "vo_stream.english")] {
            assert!(game.sound_bank_op_with_callback(name, wave, true, 1), "{name} accepted");
        }
        game.serve_sound_banks().expect("the tables parse");
        let install = std::path::Path::new(&path).parent().and_then(std::path::Path::parent).expect("the install folder").to_path_buf();
        let audio = game.audio();
        audio.borrow_mut().set_game_dir(install);
        let stream = format!("{}\\vo_stream.english.pws", mercs2_audio::stream::AUDIO_DIR);
        audio.borrow_mut().open_stream_file(&stream, "vo_stream.pws").expect("the VO stream opens");

        let host = Rc::new(RefCell::new(game));
        let sh = ScriptHost::bare().expect("the Lua host");
        sh.register_engine(host.clone()).expect("the engine binds");
        sh.exec(&format!(r#"Pg.LoadAsset("{SET}", "facefxanimationset")"#), "@preload").unwrap();
        let guid = u64::from(GUID);
        assert!(host.borrow_mut().face_bind_anim_set(guid, SET), "the actor and the set load");

        // The set's first anim the sound data holds as a cue.
        let set = with(&world.borrow(), |f| f.load_set(&mut assets.borrow_mut(), SET)).unwrap().unwrap().unwrap();
        let anim = set
            .group
            .anims
            .iter()
            .find(|a| audio.borrow().sounddb.find_cue(pandemic_hash_m2(&a.name)).is_some())
            .expect("a line of the set is a loaded cue");
        let (first, last) = anim.bounds();

        // A frame: the face component's update, then the pose with the face held, as `update_human_controllers` does.
        let frame = || {
            with(&world.borrow(), |f| f.tick(GUID, DT, 1));
            let ecs = world.borrow();
            let _face = posing(&ecs, GUID);
            draw(&sk)
        };
        let at_rest = |(records, drawn): (Vec<PoseRecord>, Vec<[[u32; 4]; 4]>)| bits(&records) == bits(&rest) && drawn == rest_drawn;
        assert!(at_rest(frame()), "no component before the first message");

        // With the mode off the voice manager posts to another path: the face hears nothing.
        assert!(host.borrow_mut().vo_cue(guid, &anim.name, 0, true, false).is_some());
        assert!(!with(&world.borrow(), |f| f.has_face(GUID)).unwrap());
        host.borrow_mut().vo_cancel_all();

        host.borrow_mut().vo_set_cinematic_mode(true);
        assert!(host.borrow_mut().vo_cue(guid, &anim.name, 0, true, false).is_some(), "the line is accepted");
        assert_eq!(host.borrow().face_current(guid), anim.name, "the line's anim plays on the face");

        println!("[face-test] {TEMPLATE}: line {} of {SET}, anim {first:.3}..{last:.3} s", anim.name);
        println!("t_s,jaw_degrees,jaw_mm,lips_apart_mm_minus_rest");
        let gap = |r: &[PoseRecord]| (distance(r[lips[0]].pos, r[lips[2]].pos) + distance(r[lips[1]].pos, r[lips[3]].pos)) / 2.0;
        let (mut jaw_most, mut lips_most, mut moving) = (0.0f64, 0.0f64, 0);
        let frames = ((last - first.min(0.0)) / DT) as usize + 30;
        let mut ended = Vec::new();
        let mut jaw_drawn = 0;
        for n in 1..=frames {
            let (records, drawn) = frame();
            jaw_drawn += usize::from(drawn[skin_jaw] != rest_drawn[skin_jaw]);
            let turned = angle(rest[jaw].quat, records[jaw].quat);
            let moved = distance(rest[jaw].pos, records[jaw].pos);
            let apart = gap(&records) - gap(&rest);
            jaw_most = jaw_most.max(turned);
            lips_most = lips_most.max(apart.abs());
            moving += usize::from(turned > 0.01);
            println!("{:.3},{turned:.3},{:.2},{:.2}", n as f32 * DT, moved * 1000.0, apart * 1000.0);
            if n >= frames - 1 {
                ended.push((bits(&records), turned, apart));
            }
        }
        println!("[face-test] jaw at most {jaw_most:.2} degrees, lips at most {:.2} mm, jaw off rest in {moving} of {frames} frames", lips_most * 1000.0);
        assert!(jaw_most > 1.0, "the jaw moves");
        assert!(lips_most > 0.001, "the lips move");
        assert!(moving > 10, "over many frames");
        assert!(jaw_drawn > 10, "the jaw's skin matrix moves with it");

        // Past the anim's end the player does not stop: the component hands it the face time, not negative, and only a
        // negative time ends a play (`0x72927A`). It holds the actor's pose with every curve at nothing, which on this
        // actor is the model's own to 0.001 degrees and 0.001 mm.
        assert_eq!(host.borrow().face_current(guid), anim.name);
        assert_eq!(ended[0].0, ended[1].0, "the face is still after the line");
        assert!(ended[1].1 < 0.001 && ended[1].2.abs() < 1e-6, "back at rest: {} degrees, {} m", ended[1].1, ended[1].2);

        // A stopped face writes nothing: bit for bit the pose without a component. `PlayFaceAnim`'s "stop" is the stop
        // message, and so is a cancelled line.
        host.borrow_mut().face_play(guid, "stop");
        assert_eq!(host.borrow().face_current(guid), "");
        assert!(at_rest(frame()));
        assert!(host.borrow_mut().vo_cue(guid, &anim.name, 0, true, false).is_some());
        let mut spoke = false;
        for _ in 0..10 {
            spoke |= !at_rest(frame());
        }
        assert!(spoke, "the line moves the face again");
        host.borrow_mut().vo_cancel(guid, &anim.name);
        assert_eq!(host.borrow().face_current(guid), "");
        assert!(at_rest(frame()));

        // An actor or set that is not there leaves the face alone.
        assert!(!host.borrow_mut().face_bind_anim_set(guid, "No_Such_Set"));
        host.borrow_mut().face_play(0x4000_0002, &anim.name);
        assert!(!with(&world.borrow(), |f| f.has_face(0x4000_0002)).unwrap(), "no controller, no component");
    }
}
