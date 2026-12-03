//! The Level page's 3D view of a world state: the engine's streaming executor over the state's layers,
//! with the camera's target as its viewer, in a world of its own (the Live page's mirror runs the same
//! executor over the layers the game reports). Entities wake by the hibernation grid around the viewer,
//! as in the game, so a state of 75,000 entities draws what is near.
//!
//! The executor reads the base archive alone, and its templates come from the shipped archives, never an
//! installed `vz-patch.wad`, as the rest of the page's reads.

use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;

use glam::Vec3;
use mercs2_core::{AnimState, GuidMap, LayerOp, ModelRef, SkinPalette, Transform, World};
use mercs2_engine::game_world::{load_streaming_world_data, StreamingWorld, StreamingWorldData};
use mercs2_engine::render::LoadProgress;
use mercs2_engine::scene::{Scene, WorldScope};
use std::cell::RefCell;
use std::rc::Rc;

/// The stages `load_streaming_world_data` reports.
const LOAD_STAGES: u32 = 6;

enum Phase {
    Idle,
    Loading(Receiver<Result<Box<StreamingWorldData>, String>>, Arc<LoadProgress>),
    Ready(Box<StreamingWorld>, Rc<RefCell<GuidMap>>),
    Failed(String),
}

/// A world state in 3D.
pub struct StateWorld {
    phase: Phase,
    pub world: World,
    pub scope: WorldScope,
    wad: String,
    /// The layers asked of the executor, and which of them it holds as static.
    asked: BTreeSet<u32>,
}

impl Default for StateWorld {
    fn default() -> StateWorld {
        StateWorld { phase: Phase::Idle, world: World::new(), scope: WorldScope::new(), wad: String::new(), asked: BTreeSet::new() }
    }
}

fn load(wad: String, progress: Arc<LoadProgress>) -> Result<Box<StreamingWorldData>, String> {
    use mercs2_core::streaming::StreamingConfig;
    let cfg = StreamingConfig { block_unload_margin: 200.0, block_budget: 2, ..StreamingConfig::default() };
    let mut assets = mercs2_engine::asset::AssetSource::shipped(&wad, None)?;
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets)?;
    Ok(Box::new(load_streaming_world_data(&wad, cfg, templates, &progress)?))
}

impl StateWorld {
    pub fn ready(&self) -> bool {
        matches!(self.phase, Phase::Ready(..))
    }

    /// What the view says while the world is not all there.
    pub fn note(&self) -> Option<String> {
        match &self.phase {
            Phase::Idle => None,
            Phase::Ready(s, _) if s.settled() => None,
            Phase::Ready(s, _) => {
                let (waking, assets) = s.loading();
                Some(format!("Waking {waking} entities, {assets} assets on their way"))
            }
            Phase::Loading(_, p) => Some(format!("Loading the world: {:.0}%", p.fraction() * 100.0)),
            Phase::Failed(e) => Some(format!("The world did not load: {e}")),
        }
    }

    /// Whether it has loaded and woken what is around the viewer.
    pub fn settled(&self) -> bool {
        match &self.phase {
            Phase::Ready(s, _) => s.settled(),
            _ => false,
        }
    }

    /// Load the world of `wad`, unless it is the one loaded. What the old one put in the scene goes.
    pub fn start(&mut self, wad: &str, scene: &mut Scene) {
        if self.wad == wad && !matches!(self.phase, Phase::Failed(_)) {
            return;
        }
        scene.forget_scope(self.scope);
        *self = StateWorld { wad: wad.to_string(), ..StateWorld::default() };
        let progress = Arc::new(LoadProgress::new(LOAD_STAGES));
        let (tx, rx) = std::sync::mpsc::channel();
        let (path, p) = (wad.to_string(), progress.clone());
        std::thread::Builder::new()
            .name("level-world".into())
            .spawn(move || {
                let _ = tx.send(load(path, p));
            })
            .expect("spawn the level world loader");
        self.phase = Phase::Loading(rx, progress);
    }

    /// The scene's lights are the world's while the view shows.
    pub fn enter(&self, scene: &mut Scene) {
        if let Phase::Ready(s, _) = &self.phase {
            s.present_lights(scene);
        }
    }

    /// The other views are lit as they were.
    pub fn leave(&self, scene: &mut Scene) {
        scene.set_lights(Vec::new());
        scene.set_spot_lights(Vec::new());
        scene.clear_fog();
    }

    fn finish(&mut self, data: StreamingWorldData, scene: &mut Scene) {
        let guids = Rc::new(RefCell::new(GuidMap::new()));
        let (terrain, stream) = data.into_streaming_world(guids.clone(), self.scope);
        scene.load_model(self.scope, terrain.hash, &terrain.verts, &terrain.indices, &terrain.draws, &terrain.textures, &terrain.skin);
        self.world.spawn((
            Transform::IDENTITY,
            ModelRef { model: terrain.hash },
            AnimState::default(),
            SkinPalette { mats: scene.model_rest_palette(self.scope, terrain.hash) },
        ));
        self.phase = Phase::Ready(Box::new(stream), guids);
        self.enter(scene);
    }

    /// One frame: take a finished load, make the executor's layers `on` (the `resident` of them as the game
    /// holds its statics), and stream around `viewer`.
    pub fn step(&mut self, scene: &mut Scene, on: &BTreeSet<u32>, resident: &BTreeSet<u32>, viewer: Vec3) {
        if let Phase::Loading(rx, _) = &self.phase {
            match rx.try_recv() {
                Ok(Ok(d)) => self.finish(*d, scene),
                Ok(Err(e)) => self.phase = Phase::Failed(e),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.phase = Phase::Failed("the loader stopped before it finished".into()),
            }
        }
        let Phase::Ready(stream, guids) = &mut self.phase else { return };
        {
            let mut g = guids.borrow_mut();
            for &l in on.difference(&self.asked) {
                g.request_layer(LayerOp::Load, l, !resident.contains(&l));
            }
            for &l in self.asked.difference(on) {
                g.request_layer(LayerOp::Unload, l, !resident.contains(&l));
            }
        }
        self.asked = on.clone();
        if let Err(e) = stream.step(scene, &mut self.world, viewer.to_array(), &|_| false) {
            self.phase = Phase::Failed(e);
            return;
        }
        // The executor keeps each unit's collision until it is taken; the view draws none.
        stream.take_collision_ops();
    }
}
