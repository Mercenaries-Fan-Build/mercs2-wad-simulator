//! The workshop window: a native, engine-rendered developer tool.
//!
//! One winit loop over the engine's `Scene` (the SAME renderer `mercs2_game` boots — materials,
//! skinning, lighting, shadow are all the faithful path, not an export approximation). A rail
//! switches the page; this file holds the rail, Inspect and the Retarget / Fit benches:
//!
//! - browse/search every model + texture in the WAD (registry names via `index::AssetIndex`)
//! - preview a model with its real materials/textures, orbit camera, animation clips
//! - inspect layers: HIER bone tree, per-material draw groups (isolate/hide sub-strips),
//!   full-screen texture plates
//! - use a model as a donor: a bench writes a new contribution on it, never the model itself
//!
//! Future workbenches (mission design, model import/fix, AV replacement, unlock auditing) mount
//! into the same loop — see `docs/modernization/workshop_charter.md`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use glam::{Mat4, Quat, Vec3};
use mercs2_core::{AnimState, Entity, ModelRef, SkinPalette, Transform, World};
use mercs2_engine::mesh::{self, BoneRig, DrawGroup};
use mercs2_formats::anim_select::AnimSelector;
use mercs2_engine::render::{ClipAnim, TexMap};
use mercs2_engine::scene::{Scene, SurfaceError};
use mercs2_engine::{game_world, pose, wad};
use winit::event::{ElementState, Event, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::Window;

use crate::index::{AssetIndex, Kind};

const IDENTITY: [[f32; 4]; 4] =
    [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

// Boot-screen text scale (the engine's own overlay pass — the in-app GUI is egui, see gui.rs).
const UI_S: f32 = 2.0; // 16px glyphs

/// Text with a 2px drop shadow — keeps the overlay legible over bright 3D content.
fn text_sh(scene: &mut Scene, x: f32, y: f32, scale: f32, color: [f32; 4], s: &str) {
    scene.ui_text(x + 2.0, y + 2.0, scale, [0.0, 0.0, 0.0, 0.9], s);
    scene.ui_text(x, y, scale, color, s);
}

pub struct Options {
    /// `--wad`: the first step of the game-archive chain ([`crate::chains::game`]). The window
    /// resolves the chain itself, so a change made in Settings re-resolves it with the same flag.
    pub wad_flag: Option<String>,
    /// Load `vz-patch.wad` beside the base (no `--no-auto-patch`).
    pub auto_patch: bool,
    /// Every `--overlay`, in argument order. See [`overlays_for`].
    pub extra_overlays: Vec<String>,
    /// `--level`: the level to open, ahead of the saved one.
    pub level: Option<String>,
    /// A Shipment folder to open in the Quartermaster dock at startup.
    ///
    /// The dock is otherwise only reachable by clicking, which makes it unverifiable from a script —
    /// and this project's standard is that a change is shown, not asserted.
    pub shipment: Option<PathBuf>,
    /// `--ui-state`: a state to open in and a frame to capture, then exit.
    pub ui_state: Option<crate::ui_state::UiState>,
}

/// The open archive set: base + overlays. Asset resolution walks the stack in REVERSE (last
/// overlay first, base last) — the retail "last-opened wins" patch rule — so DLC/patch content
/// shadows base assets exactly as in the running game.
pub(crate) struct WadStack {
    pub wads: Vec<wad::Wad>,
    pub labels: Vec<String>,
    /// The engine's block-residency + hash-keyed chunk registry. The workshop must resolve assets the
    /// way the game does — make the owning block resident, register every chunk it carries, first-wins
    /// — or it is inspecting containers in isolation rather than simulating the engine.
    /// See `mercs2_engine::registry` and `docs/modernization/model_render_gate_spec.md` §2b.
    pub registry: mercs2_engine::registry::AssetRegistry,
    /// Memo for [`WadStack::texture_best`]. Assembling a texture's full mip chain means walking its
    /// whole c3-cell subtree, and a model's materials share textures (and cells) heavily — so the
    /// uncached cost was paid once per material slot, which is what made full-res "too slow" and got
    /// the resident tail wired into model loads instead. Cached, each texture is walked once.
    tex_cache: HashMap<u32, mercs2_formats::texture::TextureData>,
    /// The game's other WADs beside the base ([`mercs2_quartermaster::game::side_wad_files`]),
    /// opened read-only. The game loads
    /// each in its own slot, so they never shadow the stack: a source index `wads.len() + i` names
    /// `side[i]`, and resolution reads them only after the stack.
    pub side: Vec<wad::Wad>,
    /// `side[i]`'s path.
    pub side_labels: Vec<String>,
    /// Every side WAD looked for and what became of it — what Settings' "What it opened" lists.
    pub side_report: Vec<(String, SideWad)>,
    /// The layouts compact containers inflate through, read from the base WAD at the first one.
    schemas: Option<mercs2_formats::be_to_le::ecs::ComponentSchemas>,
}

/// What became of one side WAD ([`mercs2_quartermaster::game::side_wad_files`]).
pub(crate) enum SideWad {
    /// Opened, from this path.
    Opened(String),
    /// No such file beside the base.
    Absent,
    /// Present but it would not open: the path and the error.
    Unreadable(String),
}

impl WadStack {
    pub fn open(base: &str, overlays: &[String]) -> Result<WadStack, String> {
        let mut wads = vec![wad::open(base)?];
        let mut labels = vec![base.to_string()];
        for o in overlays {
            match wad::open(o) {
                Ok(w) => {
                    eprintln!("[workshop] overlay: {o}");
                    wads.push(w);
                    labels.push(o.clone());
                }
                Err(e) => eprintln!("[workshop] overlay {o}: {e} (skipped)"),
            }
        }
        let mut side = Vec::new();
        let mut side_labels = Vec::new();
        let mut side_report = Vec::new();
        // The game's own WADs beside `vz.wad` that Inspect reads besides the stack.
        for file in mercs2_quartermaster::game::side_wad_files() {
            let found = match mercs2_quartermaster::sound::sibling_wad(std::path::Path::new(base), &file) {
                Ok(p) => p,
                Err(_) => {
                    side_report.push((file, SideWad::Absent));
                    continue;
                }
            };
            let path = found.to_string_lossy().into_owned();
            match wad::open(&path) {
                Ok(w) => {
                    side.push(w);
                    side_labels.push(path.clone());
                    side_report.push((file, SideWad::Opened(path)));
                }
                Err(e) => side_report.push((file, SideWad::Unreadable(format!("{path}: {e}")))),
            }
        }
        Ok(WadStack { wads, labels, registry: Default::default(), tex_cache: HashMap::new(), side, side_labels, side_report, schemas: None })
    }

    /// No archive open: the window's state before a boot brings one in.
    pub fn empty() -> WadStack {
        WadStack {
            wads: Vec::new(),
            labels: Vec::new(),
            registry: Default::default(),
            tex_cache: HashMap::new(),
            side: Vec::new(),
            side_labels: Vec::new(),
            side_report: Vec::new(),
            schemas: None,
        }
    }

    /// Short display tag for an asset's source wad: base = "", an overlay = "+<file stem>", a side
    /// WAD = " · <file stem>".
    pub fn tag(&self, src: usize) -> String {
        if src == 0 {
            return String::new();
        }
        let stem = |p: &str| {
            std::path::Path::new(p).file_stem().and_then(|s| s.to_str()).unwrap_or("wad").to_string()
        };
        match self.labels.get(src) {
            Some(l) => format!("+{}", stem(l)),
            None => match self.side_labels.get(src - self.labels.len()) {
                Some(l) => format!(" · {}", stem(l)),
                None => format!(" · source {src}"),
            },
        }
    }

    /// The path of source `src` (a stack WAD, then the side WADs).
    pub fn source_path(&self, src: usize) -> &str {
        self.labels
            .get(src)
            .or_else(|| self.side_labels.get(src.wrapping_sub(self.labels.len())))
            .map_or("", String::as_str)
    }

    /// Source `src`'s WAD (a stack WAD, then the side WADs).
    pub fn source_mut(&mut self, src: usize) -> Option<&mut wad::Wad> {
        let n = self.wads.len();
        if src < n {
            self.wads.get_mut(src)
        } else {
            self.side.get_mut(src - n)
        }
    }

    /// Model container by hash, resolved through the engine's residency registry — the owning block
    /// goes resident and registers all of its chunks, exactly as the game's block streaming does.
    pub fn extract_container(&mut self, hash: u32) -> Result<Vec<u8>, String> {
        let WadStack { wads, registry, .. } = self;
        registry
            .resolve(wads, wad::MODEL_TYPE_HASH, hash)
            .and_then(|c| registry.slice(c).map(<[u8]>::to_vec))
            .ok_or_else(|| format!("0x{hash:08X}: no model chunk in any open wad"))
    }

    /// The container of type `type_hash` named `hash`, resolved through the residency registry like
    /// every other asset (overlays first).
    pub fn typed_container(&mut self, type_hash: u32, hash: u32) -> Result<Vec<u8>, String> {
        let WadStack { wads, registry, .. } = self;
        let c = registry
            .resolve(wads, type_hash, hash)
            .and_then(|c| registry.slice(c).map(<[u8]>::to_vec))
            .ok_or_else(|| format!("0x{hash:08X}: no chunk of type 0x{type_hash:08X} in any open wad"))?;
        if type_hash == mercs2_formats::types::TYPE_HASH_LAYER {
            return self.named_ecs(c);
        }
        Ok(c)
    }

    /// An ECS container in the named form its readers take. A compact one, as the DLC stores it,
    /// inflates through the layouts of the game's `vz.wad` beside the base, whichever level is open,
    /// with the names boot resolves: the bundle's, then the checkout's name home where there is one.
    fn named_ecs(&mut self, container: Vec<u8>) -> Result<Vec<u8>, String> {
        use mercs2_formats::be_to_le::ecs::{is_compact, ComponentSchemas};
        if !is_compact(&container) {
            return Ok(container);
        }
        if self.schemas.is_none() {
            let base = self.labels.first().ok_or("no base WAD is open")?;
            let vz = mercs2_quartermaster::sound::sibling_wad(std::path::Path::new(base), "vz.wad")?;
            let mut schemas = ComponentSchemas::from_vz_wad(&vz)?;
            schemas.add_names(crate::index::load_all_names()?.into_values());
            if let Some((_, held)) = crate::statenamer::StateNamer::open()? {
                schemas.add_names(held.into_values());
            }
            self.schemas = Some(schemas);
        }
        self.schemas.as_ref().expect("set above").inflate(&container)
    }

    /// The vz wardrobe and character map, read from the game's `vz.wad` beside the base WAD alone: a
    /// save's costume restores through vz's own scripts, whatever else the stack mounts.
    pub fn vz_outfits(&self) -> Result<mercs2_quartermaster::outfits::RetailLevel, String> {
        let base = self.labels.first().ok_or("no base WAD is open")?;
        let vz = mercs2_quartermaster::sound::sibling_wad(std::path::Path::new(base), "vz.wad")?;
        mercs2_quartermaster::outfits::read_vz(&vz)
    }

    /// A string table by asset name (`english`, `french`, …) as `key_hash -> text`, resolved through
    /// the residency registry like every other asset (overlays first). Keys are hashed by their bare
    /// name — look one up with `mercs2_formats::stringdb::key_hash`.
    pub fn string_table(&mut self, name: &str) -> Result<HashMap<u32, String>, String> {
        let name_hash = mercs2_formats::hash::pandemic_hash_m2(name);
        let WadStack { wads, registry, .. } = self;
        let container = registry
            .resolve(wads, mercs2_formats::types::TYPE_HASH_STRINGDB, name_hash)
            .and_then(|c| registry.slice(c).map(<[u8]>::to_vec))
            .ok_or_else(|| format!("string table `{name}`: not in any open wad"))?;
        let keys = mercs2_formats::ucfx::extract_chunk_body(&container, b"KEYS")
            .ok_or_else(|| format!("string table `{name}`: no KEYS chunk"))?;
        let strs = mercs2_formats::ucfx::extract_chunk_body(&container, b"STRS")
            .ok_or_else(|| format!("string table `{name}`: no STRS chunk"))?;
        let db = mercs2_formats::stringdb::parse(&keys, &strs)
            .map_err(|e| format!("string table `{name}`: {e}"))?;
        Ok(db.entries.into_iter().map(|e| (e.key_hash, e.text)).collect())
    }

    /// Who speaks each FaceFX anim set ([`mercs2_engine::facecast`]).
    pub fn face_cast(&mut self, templates: &[mercs2_formats::mixr::KitTemplate]) -> Result<mercs2_engine::facecast::Cast, String> {
        use mercs2_engine::facecast;
        let mut scripts = HashMap::new();
        for m in facecast::MODULES {
            let name = m.to_ascii_lowercase();
            let code = self.script_bytecode(&name)?;
            scripts.insert(name, code);
        }
        let fetch = move |name: &str| scripts.get(name).cloned().ok_or_else(|| format!("`{name}` is not one of facecast::MODULES"));
        let wads = &mut self.wads;
        facecast::Cast::read(fetch, |layer| facecast::layer_block(wads, layer), templates)
    }

    /// A shipped script's LuaQ bytecode by module name (`wifmissiondata`, `mrxrewarddata`, …),
    /// resolved through the residency registry like every other asset (overlays first).
    pub fn script_bytecode(&mut self, name: &str) -> Result<Vec<u8>, String> {
        let name_hash = mercs2_formats::hash::pandemic_hash_m2(name);
        let WadStack { wads, registry, .. } = self;
        let container = registry
            .resolve(wads, mercs2_formats::types::TYPE_HASH_SCRIPT, name_hash)
            .and_then(|c| registry.slice(c).map(<[u8]>::to_vec))
            .ok_or_else(|| format!("script `{name}`: not in any open wad"))?;
        let lay = mercs2_formats::scripts_block::parse_container(&container)
            .map_err(|e| format!("script `{name}`: {e}"))?;
        Ok(container[lay.luaq_off..lay.csum_off].to_vec())
    }

    /// Every `worldentity` template's name by key (`0x80005FD3 -> "C4"`), from the container's
    /// `Name` records — the names `Pg.Spawn` resolves. The container resolves through the residency
    /// registry like every other asset (overlays first).
    pub fn template_names(&mut self) -> Result<HashMap<u32, String>, String> {
        use mercs2_formats::worldentity::{
            WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH,
        };
        let WadStack { wads, registry, .. } = self;
        let container = registry
            .resolve(wads, WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)
            .and_then(|c| registry.slice(c).map(<[u8]>::to_vec))
            .ok_or("worldentity: not in any open wad")?;
        let container = self.named_ecs(container)?;
        let we = WorldEntity::parse(&container).map_err(|e| format!("worldentity: {e}"))?;
        let mut out = HashMap::new();
        for (name, keys) in we.names().map_err(|e| format!("worldentity: {e}"))? {
            for &k in keys {
                out.entry(k).or_insert_with(|| name.clone());
            }
        }
        Ok(out)
    }

    /// The `worldentity` container — the world's templates — resolved as the singleton class it is,
    /// through the same residency registry.
    pub fn worldentity(&mut self) -> Result<Vec<u8>, String> {
        let WadStack { wads, registry, .. } = self;
        let c = registry
            .resolve_singleton(wads, mercs2_formats::worldentity::WORLDENTITY_TYPE_HASH)
            .and_then(|(_, c)| registry.slice(c).map(<[u8]>::to_vec))
            .ok_or_else(|| "no worldentity chunk in any open wad".to_string())?;
        self.named_ecs(c)
    }

    /// Every source in resolution order: the stack last-opened first, then the side WADs.
    pub fn resolution_order(&self) -> Vec<usize> {
        let n = self.wads.len();
        (0..n).rev().chain(n..n + self.side.len()).collect()
    }

    /// The raw containers of a model's LOD-block chain (coarsest first), from the first open wad that
    /// carries it ([`Self::resolution_order`]) — the same resolution as [`Self::model`], whose rungs
    /// they are.
    pub fn model_lods(&mut self, hash: u32) -> Result<Vec<wad::ModelLod>, String> {
        let mut last = format!("0x{hash:08X}: no model chunk in any open wad");
        for src in self.resolution_order() {
            let Some(w) = self.source_mut(src) else { continue };
            if !wad::has_model(w, hash) {
                continue;
            }
            match wad::extract_model_lods(w, hash) {
                Ok(l) => return Ok(l),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// The assembled model — LOD-block chain joined through the resident block, from the first
    /// open wad that carries it ([`Self::resolution_order`]).
    pub fn model(&mut self, hash: u32) -> Result<mercs2_engine::model::Model, String> {
        let mut last = format!("0x{hash:08X}: no model chunk in any open wad");
        for src in self.resolution_order() {
            let Some(w) = self.source_mut(src) else { continue };
            if !wad::has_model(w, hash) {
                continue;
            }
            match mercs2_engine::model::Model::load(w, hash) {
                Ok(m) => return Ok(m),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Resident-mip texture (fast path — model loads).
    pub fn texture_resident(&mut self, hash: u32) -> Result<mercs2_formats::texture::TextureData, String> {
        for i in (0..self.wads.len()).rev() {
            match wad::extract_texture(&mut self.wads[i], hash) {
                Ok(t) => return Ok(t),
                Err(e) if i == 0 => return Err(e),
                Err(_) => {}
            }
        }
        Err(format!("0x{hash:08X}: not in any open wad"))
    }

    /// Full streamed resolution — the texture's higher mips assembled from the finer LOD blocks of
    /// its own c3-cell subtree (`wad::extract_texture_hires`). This is what EVERY consumer wants:
    /// the resident block alone ships a coarse mip tail, so a 1024² normal map resolves to 32×32 and
    /// a PNG written from it is a mostly-empty plate. Memoized, because the subtree walk is the only
    /// reason anything settled for the tail.
    pub fn texture_best(&mut self, hash: u32) -> Result<mercs2_formats::texture::TextureData, String> {
        if let Some(t) = self.tex_cache.get(&hash) {
            return Ok(t.clone());
        }
        let mut last = format!("0x{hash:08X}: not in any open wad");
        // The stack last-opened first, then the side WADs (a texture only `shell.wad` ships).
        for src in self.resolution_order() {
            match self.texture_from(src, hash) {
                Ok(t) => {
                    self.tex_cache.insert(hash, t.clone());
                    return Ok(t);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// The texture `hash` at full streamed resolution from source `src` alone — the copy one WAD
    /// holds, for comparing it with another WAD's.
    pub fn texture_from(&mut self, src: usize, hash: u32) -> Result<mercs2_formats::texture::TextureData, String> {
        let w = self.source_mut(src).ok_or_else(|| format!("no source {src}"))?;
        wad::extract_texture_hires(w, hash).or_else(|_| wad::extract_texture(w, hash))
    }

    /// Generic rig-matched clips: first wad (reverse order) whose animgroups drive this rig.
    pub fn clips_for_model(&mut self, rig: &[BoneRig]) -> Vec<ClipAnim> {
        for i in (0..self.wads.len()).rev() {
            let v = game_world::load_clips_for_model(&mut self.wads[i], rig);
            if !v.is_empty() {
                return v;
            }
        }
        Vec::new()
    }

    /// A specific clip bound to a rig — searched across the whole stack (a DLC model's clips may
    /// ship in the patch while the character tables live in the base).
    pub fn clip_for_rig(&mut self, hier: &[u32], want: u32) -> Option<ClipAnim> {
        for i in (0..self.wads.len()).rev() {
            if let Some(c) = game_world::load_clip_for_rig(&mut self.wads[i], hier, Some(want)) {
                return Some(c);
            }
        }
        None
    }

    /// The resident AnimationLookup — base first (that's where block 3185 lives).
    pub fn anim_selector(&mut self) -> Option<AnimSelector> {
        for i in 0..self.wads.len() {
            if let Some(s) = load_anim_selector(&mut self.wads[i]) {
                return Some(s);
            }
        }
        None
    }
}

/// Background clip loader: a worker thread with its OWN `WadStack`, so the per-clip animgroup
/// scan + wavelet decode never stalls the frame loop (a cold clip takes long enough to read as
/// a freeze). Results are drained once per frame; `inflight` drives the status-bar spinner and
/// dedupes repeat clicks.
struct ClipLoader {
    tx: std::sync::mpsc::Sender<ClipJob>,
    rx: std::sync::mpsc::Receiver<ClipDone>,
    /// (preview hash, clip hash) requests not yet answered.
    inflight: HashSet<(u32, u32)>,
}

struct ClipJob {
    preview: u32,
    hier: Vec<u32>,
    hash: u32,
}

struct ClipDone {
    preview: u32,
    hash: u32,
    clip: Option<ClipAnim>,
}

impl ClipLoader {
    fn spawn(base: String, overlays: Vec<String>) -> ClipLoader {
        let (tx, jrx) = std::sync::mpsc::channel::<ClipJob>();
        let (dtx, rx) = std::sync::mpsc::channel::<ClipDone>();
        std::thread::spawn(move || {
            // Own WAD handles (file positions are stateful — the render loop's stack can't be
            // shared). Opened lazily on the first job so boot isn't paying for it.
            let mut stack: Option<WadStack> = None;
            while let Ok(job) = jrx.recv() {
                if stack.is_none() {
                    match WadStack::open(&base, &overlays) {
                        Ok(s) => stack = Some(s),
                        Err(e) => {
                            eprintln!("[workshop] clip loader: {e}");
                            return;
                        }
                    }
                }
                let clip = stack.as_mut().unwrap().clip_for_rig(&job.hier, job.hash);
                if dtx.send(ClipDone { preview: job.preview, hash: job.hash, clip }).is_err() {
                    return;
                }
            }
        });
        ClipLoader { tx, rx, inflight: HashSet::new() }
    }

    /// Queue a decode+bind unless the same (preview, clip) is already in flight.
    fn request(&mut self, preview: u32, hier: &[u32], hash: u32) {
        if self.inflight.insert((preview, hash)) {
            let _ = self.tx.send(ClipJob { preview, hier: hier.to_vec(), hash });
        }
    }
}

/// FaceFX on the preview: the actor of model `model`, the anim set the FaceFX tab opened for it,
/// and the anim playing or the pose held. Applied only while `model` is the model shown.
struct FacePlay {
    model: u32,
    actor: String,
    rig: mercs2_engine::anim::facefx::FaceRig,
    /// The set's label and the set; `None` when an actor row opened it.
    set: Option<(String, mercs2_formats::facefx::AnimSet)>,
    anim: Option<usize>,
    hold: Option<String>,
    time: f32,
    /// Whether the camera has been put on the face since the FaceFX row opened.
    framed: bool,
    /// Whether a set starts playing on the first frame its model is shown (false once a time is
    /// set to hold at).
    play_on_open: bool,
    /// Whether the playing anim's voice line is still to be read; the face holds at the anim's
    /// start until it is (or cannot be).
    voice_due: bool,
    /// The playing anim's voice line, once read; `None` for a take with none. The player follows
    /// the anim's time through [`crate::audioplay::follow`].
    line: Option<VoiceLine>,
    /// The `english` text of each anim of the set, by the anim's name; or why there is none.
    texts: Result<Vec<Option<String>>, String>,
    /// Whether the inspector has been scrolled to the card since the FaceFX row opened.
    card_shown: bool,
    /// The take has ended or been stopped: the face is at its reference pose and the line is off,
    /// as past an anim's end in the game. Play starts it from the top.
    stopped: bool,
}

/// A take's voice line: its samples, and where they came from for the status bar.
struct VoiceLine {
    clip: u32,
    samples: Vec<i16>,
    rate: u32,
    channels: u8,
    from: String,
}

impl VoiceLine {
    fn length_s(&self) -> f32 {
        self.samples.len() as f32 / self.channels.max(1) as f32 / self.rate.max(1) as f32
    }
}

/// One frame of a take's time: the time after `dt`, or `None` when the take ended. A repeating take
/// goes back to its start instead.
fn take_step(time: f32, dt: f32, length: f32, repeat: bool) -> Option<f32> {
    let t = time + dt;
    match (t > length, repeat) {
        (false, _) => Some(t),
        (true, true) => Some(0.0),
        (true, false) => None,
    }
}

impl FacePlay {
    /// The playing take's length: its anim's end, or its line's when the voice runs on past the
    /// face. 0 with no take.
    fn length(&self) -> f32 {
        let end = match (&self.set, self.anim) {
            (Some((_, s)), Some(i)) => s.group.anims[i].bounds().1,
            _ => 0.0,
        };
        end.max(self.line.as_ref().map_or(0.0, VoiceLine::length_s))
    }

    /// The camera that frames the face: target, distance and yaw. The target is the face bones' bind
    /// positions' centre, the distance six times their spread (at least 0.5 m), and the camera
    /// stands where the face looks: from the first face bone's parent (the head) out through that
    /// centre, level.
    fn framing(&self, rig: &[BoneRig]) -> Option<(Vec3, f32, f32)> {
        let pos = |r: &BoneRig| Vec3::new(r.world_bind[3][0], r.world_bind[3][1], r.world_bind[3][2]);
        let bones: Vec<&BoneRig> = self
            .rig
            .bone_names()
            .filter_map(|n| {
                let h = mercs2_formats::hash::pandemic_hash_m2(n);
                rig.iter().find(|r| r.name_hash == h)
            })
            .collect();
        let first = bones.first()?;
        let c = bones.iter().map(|r| pos(r)).sum::<Vec3>() / bones.len() as f32;
        let spread = bones.iter().map(|r| (pos(r) - c).length()).fold(0.0, f32::max);
        let head = rig.get(usize::try_from(first.parent).ok()?).map(pos)?;
        let out = c - head;
        Some((c, (spread * 6.0).max(0.5), (-out.x).atan2(-out.z)))
    }

    /// The face bones' local transforms now, each with the preview bone it replaces; a face bone
    /// the model's skeleton lacks is an error naming it.
    fn locals(&self, rig: &[BoneRig]) -> Result<Vec<(usize, mercs2_formats::anim::QsTransform)>, String> {
        let poses = match (&self.set, self.anim, &self.hold) {
            (Some((_, s)), Some(i), _) if !self.stopped => self.rig.solve(&self.rig.bind(&s.group.anims[i]), self.time)?,
            (_, _, Some(n)) => self.rig.hold(n)?,
            _ => self.rig.reference_pose(),
        };
        poses
            .into_iter()
            .map(|p| {
                let h = mercs2_formats::hash::pandemic_hash_m2(&p.name);
                let b = rig.iter().position(|r| r.name_hash == h).ok_or_else(|| format!("face bone {} is not in the model's skeleton", p.name))?;
                Ok((b, p.local))
            })
            .collect()
    }
}

/// The layer the Depot's viewport draws for an open world item: what it reads, and the view it was
/// read from (its id, the entities it marks, the selected record's entity).
struct DepotLayer {
    view: crate::layerview::LayerView,
    shown: crate::depotworld::View,
    /// The entity the camera was last framed on for the selection.
    focus: Option<u32>,
}

/// Everything loaded for the model currently on the preview pedestal.
struct Preview {
    hash: u32,
    label: String,
    entity: Entity,
    /// The scope the scene keeps `entity`'s world under.
    scope: mercs2_engine::scene::WorldScope,
    rig: Vec<BoneRig>,
    /// Bind-pose palette (identity at bind) — restored when animation is switched off.
    bind: Vec<[[f32; 4]; 4]>,
    draws: Vec<DrawGroup>,
    tex_hashes: Vec<u32>,
    /// The clip catalog: the CHARACTER-SPECIFIC set resolved through the AnimationLookup chain
    /// (ActionTable Handle → CharacterName row → ASTO clip) when the model maps to a
    /// CharacterName; else the generic rig-matched animgroup clips. See
    /// `docs/modernization/human_animation_selection.md`.
    clip_catalog: Vec<ClipEntry>,
    /// Which path filled the catalog (shown in the panels).
    character_set: Option<String>,
    /// clip hash → clip decoded + bound to THIS rig (`None` = tried, not bindable).
    clip_cache: HashMap<u32, Option<ClipAnim>>,
    /// HIER bone name-hashes (clip binding input). For a retargeted import this is the TARGET
    /// (source-of-animation) skeleton's hashes IN TARGET ORDER, so a clip binds `track_to_hier`
    /// against the target rig that `retarget_source` carries.
    hier: Vec<u32>,
    /// Present only for a retargeted foreign import: `(source_rig, target_to_source)` where
    /// `source_rig` is the game skeleton the clips are authored for (e.g. Jen) and
    /// `target_to_source[j]` maps this preview's own bone `j` → the source-rig bone that drives it.
    /// When set, the per-frame sampler uses the CROSS-SKELETON retarget (`havok_palette_retarget_cross`)
    /// so the imported mesh animates without being deformed. `None` for native models.
    retarget_source: Option<(Vec<BoneRig>, Vec<usize>)>,
    /// SEGM state/LOD tiers the container carries + the built one (F11 cycles).
    tiers: Vec<u8>,
    tier: u8,
    /// The engine's named-state machine + HIER/INDX, and the CHOSEN state per switch node
    /// (defaults follow each node's own init script). Visibility = executing those states'
    /// SHOW/Hide — game data only.
    machine: Option<mercs2_formats::orchestrator::StateMachine>,
    hier_nodes: Vec<mercs2_formats::orchestrator::HierNode>,
    indx: Vec<usize>,
    node_state: Vec<usize>,
    /// A character kit's outfits (its MIXR and the world templates that wear it) and the outfit
    /// shown, as (template name, outfit number). `None` for a model that is not a kit. A kit shows
    /// no part until an outfit is chosen — every part's switch starts hidden, as in the game.
    kit: Option<(KitOutfits, Option<(String, usize)>)>,
    /// The kit's parts, named by what each shows (`kit_part_names`), or why they could not be;
    /// empty for a model that is not a kit. The Character kit section shows the error in place
    /// of its pickers.
    kit_parts: Result<Vec<PartName>, String>,
    /// The object's HEALTH fraction (1.0 = full, 0.0 = destroyed). Drives the destruction machine:
    /// `node_states_for_health` picks each node's state, so the inspector shows the real pristine →
    /// damaged → wreck progression instead of hand-picked states.
    health: f32,
    /// Eyeball-test toggle: hide `*_ruin*` sub-strips to judge whether they're legit geometry.
    hide_ruin: bool,
    /// The live node-enable table (clause 3) the gate is using — so the inspector can say WHY a mesh
    /// is hidden (LOD-mask miss vs its HIER node switched off by the destruction state).
    node_enable: Vec<bool>,
    /// The model's rotors: a `PgRotorBoneController` per `Rotor` record of its templates whose hub it
    /// has (`mercs2_formats::rotor::model_rotors_in`), each with its hub's subtree, hub first.
    rotors: Vec<(mercs2_engine::vehicle::rotor::RotorController, Vec<usize>)>,
    /// The rotor speed the rotors read, for a model a `_HelicopterPhysics` template names. `None`
    /// otherwise: a boat's propellers read another physics, not decoded, and stand at speed 0.
    heli: Option<mercs2_engine::vehicle::rotor::HeliRotor>,
    /// The vertical control the rotor speed steps with: 1.0 spins up, 0.0 runs down.
    rotor_input: f32,
    /// The model's authored header (AABB / node count / LOD-level count / LOD distance), for the
    /// LOD panel + camera framing. `None` for imports.
    header: Option<mercs2_formats::model_cubeize::ModelHeader>,
    /// Game scripts mentioning this asset: literal search hits from the decompiled corpus
    /// (needle shown alongside — these are search results, not classifications).
    lua_needle: String,
    lua_refs: Vec<(String, Vec<String>)>,
    cur_clip: Option<usize>,
    anim_time: f32,
    playing: bool,
    sel_group: usize,
    hidden: HashSet<usize>,
    verts: usize,
    tris: usize,
    center: Vec3,
    radius: f32,
}

/// A clip's time `dt` on from `t`: wrapped into the clip when `looping`, else held at its end. With
/// whether it still plays.
fn advance_clip(t: f32, dt: f32, duration: f32, looping: bool) -> (f32, bool) {
    let dur = duration.max(1e-3);
    let next = t + dt;
    match (looping, next >= dur) {
        (true, _) => (next % dur, true),
        (false, true) => (dur, false),
        (false, false) => (next, true),
    }
}

/// The skin palette of preview `p` posed by `ca` at time `t`, with `replace`'s bones (FaceFX's) set
/// over the clip's. A retargeted import drives its own skeleton with the source skeleton's per-bone
/// world rotation deltas, so the mesh is not deformed.
fn clip_palette(p: &Preview, ca: &ClipAnim, t: f32, replace: &[(usize, mercs2_formats::anim::QsTransform)]) -> Vec<[[f32; 4]; 4]> {
    let sample = ca.clip.sample_local(t);
    match &p.retarget_source {
        Some((source_rig, target_to_source)) => pose::havok_palette_retarget_cross(
            &p.rig,
            source_rig,
            target_to_source,
            &sample,
            &ca.track_to_hier,
            ca.num_transform_tracks,
        ),
        None => pose::havok_palette_in_place_replacing(&p.rig, &sample, &ca.track_to_hier, ca.num_transform_tracks, replace),
    }
}

/// The clip an open animation item plays on the Depot's hero (`depotanim::Want`), and for a replace
/// the shipped clip on a second copy of the hero beside it, on one clock.
struct DepotAnim {
    id: String,
    clip_id: String,
    /// The asset the clip ships as, for the viewport's chip.
    label: String,
    hero: u32,
    /// The item's clip bound to the hero; `None` when its files do not read.
    yours: Option<Result<ClipAnim, String>>,
    /// For a replace: the shipped clip bound to the hero, and the copy of the hero it plays on.
    shipped: Option<(Result<ClipAnim, String>, Entity)>,
    time: f32,
    playing: bool,
    looping: bool,
}

impl DepotAnim {
    /// The clock's length: the item's clip's, else the shipped clip's.
    fn duration(&self) -> f32 {
        match (&self.yours, &self.shipped) {
            (Some(Ok(ca)), _) | (_, Some((Ok(ca), _))) => ca.clip.duration,
            _ => 0.0,
        }
    }

    /// Apply the transport asked this frame.
    fn act(&mut self, a: crate::depotanim::AnimAct) {
        use crate::depotanim::AnimAct;
        match a {
            AnimAct::Play => {
                if !self.looping && self.time >= self.duration() {
                    self.time = 0.0;
                }
                self.playing = true;
            }
            AnimAct::Pause => self.playing = false,
            AnimAct::Restart => {
                self.time = 0.0;
                self.playing = true;
            }
            AnimAct::Seek(t) => {
                self.time = t.clamp(0.0, self.duration());
                self.playing = false;
            }
            AnimAct::Loop(on) => self.looping = on,
        }
    }

    /// What the page shows of it.
    fn live(&self) -> crate::depotanim::Live {
        crate::depotanim::Live {
            id: self.id.clone(),
            time: self.time,
            duration: self.duration(),
            playing: self.playing,
            looping: self.looping,
            yours: self.yours.as_ref().map(|r| r.as_ref().map(|_| ()).map_err(Clone::clone)),
            shipped: self.shipped.as_ref().map(|(r, _)| r.as_ref().map(|_| ()).map_err(Clone::clone)),
        }
    }

    /// Take the copy of the hero away, and put the hero back at its bind pose.
    fn close(self, (world, scope): (&mut World, mercs2_engine::scene::WorldScope), scene: &mut Scene, hero: Option<&Preview>) {
        if let Some((_, e)) = self.shipped {
            world.despawn(e).ok();
            scene.forget_entity(scope, e);
        }
        if let Some(p) = hero.filter(|p| p.hash == self.hero) {
            let _ = world.insert_one(p.entity, SkinPalette { mats: p.bind.clone() });
        }
    }
}

impl Preview {
    /// The rotor speed the rotors read: the helicopter's, else 0.
    fn rotor_speed(&self) -> f32 {
        self.heli.map_or(0.0, |h| h.speed)
    }

    /// Gate the preview at its rung: the destruction machine run into `node_state`, its controller
    /// events latching the rotors (and losing the helicopter's main rotor), and each rotor's blur and
    /// blade records laid over it, rebuilt as `FUN_004727B0` does. The machine is re-run from the
    /// chosen states each time, so restoring health clears the latches retail never clears. A model
    /// with neither a machine nor rotors gets no table, which passes clause 3 for every segment.
    fn regate(&mut self, scene: &mut Scene) -> Result<(), String> {
        let speed = self.rotor_speed();
        let mut rotors: Vec<_> = self.rotors.iter().map(|(c, _)| *c).collect();
        let (node_enable, events) =
            node_enable_with_rotors(self.machine.as_ref(), &self.hier_nodes, &self.node_state, &mut rotors, speed, &Default::default())?;
        for ((c, _), r) in self.rotors.iter_mut().zip(rotors) {
            c.killed = r.killed;
        }
        if let Some(h) = &mut self.heli {
            h.rotor_lost = false;
            if h.mode == 2 {
                h.mode = 0;
            }
            for &(e, _) in &events {
                h.on_controller_event(e);
            }
        }
        let rs = mercs2_engine::render_state::RenderState { lod: self.tier.trailing_zeros() as u8, view_state: self.tier, node_enable };
        for (gi, d) in self.draws.iter().enumerate() {
            if rs.segment_visible(d.lod_mask, d.node) {
                self.hidden.remove(&gi);
            } else {
                self.hidden.insert(gi);
            }
        }
        self.node_enable = rs.node_enable.clone();
        scene.set_entity_render_state(self.scope, self.entity, rs);
        Ok(())
    }
}

/// The node-enable table of a model whose destruction machine stands in `node_state`, with `rotors`
/// at rotor `speed` over it: the machine's records, each rotor latched by the machine's controller
/// events and recording its blur and blade nodes, rebuilt as `FUN_004727B0` does; and those events.
/// `template` is the entity's `OSMStateParameter` records, empty for a model shown on its own.
/// A model with neither a machine nor rotors gets no table, which passes clause 3 for every segment.
pub(crate) fn node_enable_with_rotors(
    machine: Option<&mercs2_formats::orchestrator::StateMachine>,
    hier: &[mercs2_formats::orchestrator::HierNode],
    node_state: &[usize],
    rotors: &mut [mercs2_engine::vehicle::rotor::RotorController],
    speed: f32,
    template: &mercs2_formats::orchestrator::TemplateStates,
) -> Result<(Vec<bool>, Vec<(u32, u32)>), String> {
    use mercs2_formats::orchestrator as orch;
    let (mut records, events) = match machine {
        Some(sm) => {
            let run = orch::machine_run_in(sm, hier, node_state, template)?;
            (run.records, run.controller_events)
        }
        None if rotors.is_empty() => return Ok((Vec::new(), Vec::new())),
        None => (orch::NodeEnableRecords { base: true, records: vec![None; hier.len()] }, Vec::new()),
    };
    for c in rotors.iter_mut() {
        c.killed = false;
        for &(e, n) in &events {
            c.on_controller_event(e, n, hier);
        }
        c.record(c.shows(speed, false), hier, &mut records)?;
    }
    Ok((records.table(hier)?, events))
}

/// One row of the preview's clip catalog.
struct ClipEntry {
    hash: u32,
    /// Every ActionTable Handle this clip answers (character-specific path only; empty for the
    /// generic rig-matched fallback). Drives the loadout-compatibility table.
    handles: Vec<u32>,
    /// Display name: the corpus name when the hash resolves, else a deterministic PROCEDURAL
    /// name built from the animation-table rows that select this clip (see
    /// `procedural_clip_name`). `None` when neither source names it.
    name: Option<String>,
    /// `name` or the hex hash — status messages and copy actions.
    label: String,
    /// Every table value the clip is selected by — `(column, value)` of each ActionTable row's state
    /// cells, then its lookup and vehicle key cells — without the none-sentinel and the small flag
    /// values, first occurrence first (`clip_cells`). Empty for the generic fallback.
    values: Vec<(&'static str, u32)>,
}

/// Full-screen texture plate view (rendered through the engine's loading-plate path).
struct TexView {
    hashes: Vec<u32>,
    labels: Vec<String>,
    idx: usize,
    /// Dims/format of the currently bound plate (for the caption).
    info: String,
    /// A single catalog row's texture: every source holding it (the row's own first), whether each
    /// copy's bytes differ from the first's, and the source shown. Empty for a model's texture list,
    /// which resolves each texture through the stack.
    copies: Vec<(usize, bool)>,
    src: Option<usize>,
}

impl TexView {
    /// A model's textures, each resolved through the stack.
    fn of_list(hashes: Vec<u32>, labels: Vec<String>) -> TexView {
        TexView { hashes, labels, idx: 0, info: String::new(), copies: Vec::new(), src: None }
    }
}

/// Every source of a texture row (`src` first, then `others`), each with whether its copy differs
/// from `src`'s — compared on the decoded texture, so two byte-identical copies in different WADs
/// read the same.
fn texture_copies(w: &mut WadStack, hash: u32, src: usize, others: &[usize]) -> Vec<(usize, bool)> {
    let first = w.texture_from(src, hash).ok();
    let mut out = vec![(src, false)];
    for &o in others {
        let differs = match (&first, w.texture_from(o, hash)) {
            (Some(a), Ok(b)) => a.mip0 != b.mip0 || a.width != b.width || a.height != b.height || a.format != b.format,
            _ => true,
        };
        out.push((o, differs));
    }
    out
}

/// One user intention, queued from EITHER a keyboard shortcut or an inspector-GUI widget and
/// executed once per frame where every `&mut` is free — so the GUI and the keys share one
/// implementation instead of two drifting copies.
/// How loud one log line is. Inferred from the message rather than declared, because every
/// `status = …` site in this file already writes in a settled house style (`"… FAILED: {e}"`,
/// `"could not …"`), and threading a level through forty call sites would be a change with no
/// behavioural payoff.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LogLevel {
    Info,
    Warn,
    Error,
}

impl LogLevel {
    fn of(msg: &str) -> LogLevel {
        let m = msg.to_ascii_lowercase();
        if m.contains("failed") || m.contains("could not") || m.contains("cannot") || m.contains("error")
        {
            LogLevel::Error
        } else if m.contains("blocked") || m.contains("warn") || m.contains("refus") {
            LogLevel::Warn
        } else {
            LogLevel::Info
        }
    }
    fn colour(self) -> egui::Color32 {
        match self {
            LogLevel::Info => crate::gui::theme::DIM,
            LogLevel::Warn => crate::gui::theme::BRASS,
            LogLevel::Error => crate::gui::theme::BAD,
        }
    }
    fn tag(self) -> &'static str {
        match self {
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "FAIL",
        }
    }
}

/// One line of session history. The status bar shows only the LATEST message, so without this the
/// previous forty are gone — including every error that scrolled past while something else
/// succeeded. That is what made the rail's "Log" button a button with nothing behind it.
struct LogLine {
    /// Seconds since the window opened. A wall clock would be better in a bug report and worse
    /// while working; this is the one that answers "did that just happen".
    t: f32,
    level: LogLevel,
    text: String,
}

/// Keep the log bounded — a long session with a busy clip loader produces thousands of lines and
/// none of the old ones justify an unbounded allocation.
const LOG_CAP: usize = 2000;

fn push_log(log: &mut std::collections::VecDeque<LogLine>, t: f32, text: &str) {
    if log.len() == LOG_CAP {
        log.pop_front();
    }
    log.push_back(LogLine { t, level: LogLevel::of(text), text: text.to_string() });
}

enum Act {
    /// Load the browser row at `filtered[i]` (models → preview, textures → plate view).
    LoadRow(usize),
    Tier(u8),
    TierNext,
    ClipSel(usize),
    ClipNav(i32),
    /// Write `.1` — a name that hashes to the table value `.0` — into the name home
    /// (`crate::statenamer`), then relabel the preview's clips.
    NameValue(u32, String),
    /// Play this clip (hash, label) on the loaded model, adding it to the model's clip list.
    PlayClip(u32, String),
    /// Play anim `.0` of the FaceFX set open on the preview, from its start.
    FaceAnim(usize),
    /// Hold this face pose (a bone-pose node of the preview's actor) at full weight; `None` lets go.
    FaceHold(Option<String>),
    /// Pause the FaceFX set's playing anim at this time (seconds).
    FaceTime(f32),
    FxTime(f32),
    /// Select the entity of the open layer with this label (the `entity` capture key).
    LayerEntity(String),
    /// Frame the whole open layer.
    LayerFrame,
    /// Stop the FaceFX set's playing anim: the face goes to rest and its line ends.
    FaceStop,
    /// Open the hero picker for the clip the Anims tab shows.
    HeroPick,
    /// Make this model (hash, row label) the hero, saved in the settings.
    SetHero(u32, String),
    HeroClose,
    ClipStop,
    PlayPause,
    GroupToggle(usize),
    /// "Start a Shipment from this…": a new Shipment in a picked folder, holding this asset's first
    /// route (`quartermaster::first_route`): the asset's label and what it is.
    StartShipment(String, crate::quartermaster::Subject),
    /// Open the Export dialog for a model (the menu's "Export…", or F10 on the loaded one).
    OpenExport(u32, String),
    /// The Export dialog's "Choose…": pick the folder it writes into.
    ExportFolder,
    /// The Export dialog's "Export": write the model as the dialog says.
    RunExport,
    /// Hide every draw group except this one / show them all again.
    IsolateGroup(usize),
    ShowAllGroups,
    /// Put switch node `.0` into its state index `.1` and re-execute the machine's SHOW/Hide.
    NodeState(usize, usize),
    /// Show a character kit's outfit `.1` of the template named `.0` (`KitOutfits::of_template`).
    Outfit(String, usize),
    /// Set the object's HEALTH fraction (0..1) and drive the destruction machine from it — pristine
    /// at full, damaged/on-fire as it drops, wreck at 0. The systemic replacement for hand-picking
    /// per-node states.
    SetHealth(f32),
    /// Set the vertical control a helicopter preview's rotor speed steps with: 1.0 spins it up,
    /// 0.0 runs it down.
    RotorInput(f32),
    /// Toggle hiding every draw group whose diffuse is a `*_ruin*` material (the eyeball test).
    ToggleRuin,
    TexOfPreview,
    TexNav(i32),
    /// Show the plate's copy from this source (a texture more than one WAD holds).
    TexSource(usize),
    TexClose,
    /// Open a decompiled game script (corpus path) in the read-only Lua viewer.
    LuaOpen(String),
    /// Open a decompiled game script in the Lua viewer scrolled to a specific 1-based line —
    /// used by the Missions blueprint editor's "Jump to source" verb.
    LuaOpenAt(String, u32),
    /// Mod project: set the donor model for the next new asset.
    ModDonor(u32, String),
    /// Mod project: package the current imported preview as a new asset named this.
    ModAdd(String),
    /// Mod project: drop item i.
    ModRemove(usize),
    /// Publish the mod project to a patch WAD (background worker).
    Publish,
    /// Conform: seed the transform fields from the real-envelope auto-fit (donor vs import).
    ConformAutofit,
    /// Conform: draw the donor template at the origin as a visual reference (replacing the last one).
    LoadDonorRef,
    /// Load a model by hash onto the preview pedestal (Model Workbench inventory click).
    LoadModelHash(u32, String),
    /// Load a model by hash into the Depot's own preview (an opened item's subject).
    DepotLoadModel(u32, String),
    /// Library: show a texture's plate straight from the catalog.
    LoadTexture(u32, String),
    /// Library routing: a new Depot item of `kind` with this asset as its donor/target, through the
    /// Depot's New item dialog (`depot.md`, New Depot item from this).
    NewDepotItem(&'static str, u32, String),
    /// Library routing: open a bench with this asset as its donor. Nothing is written until the
    /// bench saves.
    Bench(crate::quartermaster::Craft, u32, String),
    /// Skeleton workbench: set the target character skeleton and (re)compute the bone map.
    RetargetSetTarget(u32, String),
    /// Skeleton workbench: recompute the source→target bone map from the current source + target.
    RetargetRemap,
    /// Skeleton workbench: apply the retarget — remap the import's per-vertex joints/weights onto the
    /// target HIER skeleton and rebuild the preview with the conformed skinning.
    RetargetApply,
    /// Skeleton workbench: user override — map source bone `.0` onto target bone `.1` (`None` = clear).
    RetargetManual(usize, Option<usize>),
    /// Skeleton workbench: fill the still-unmapped source bones by nearest target bone in 3D space.
    RetargetAlignPos,
    /// Open a native file picker and import the chosen .obj/.gltf/.glb (same path as drag-drop).
    ImportModel,
    /// Skeleton workbench: FAITHFUL export — re-pose the imported rig onto the target skeleton with
    /// shipped-format skinning (palette-relative BLENDINDICES + INFO(56) range table, via
    /// `mercs2_formats::char_skin`) and inject into the target donor block. Prompts for an output file.
    ExportFaithfulCharacter,
    /// Write a buildable Shipment from the CURRENT retarget — including hand-adjusted bones, which
    /// exist nowhere but this UI and so cannot be recovered by any headless rebuild.
    ExportShipment,
    /// Skeleton workbench: unload the current import from the GPU + the `imported` store and reset
    /// all retarget state (map / target / source path / selection), so a fresh model can be imported
    /// from a clean slate without restarting the app.
    ClearImport,
}

/// The workbench the tool is focused on. One persistent workspace: the activity rail switches which
/// workbench is active (navigator + inspector reconfigure); the viewport and camera never reset.
/// Replaces the old two-page Browser/Model-Workbench toggle.
#[derive(PartialEq, Clone, Copy)]
enum Workbench {
    /// Browse + read every asset: info, LOD, destruction, segments, animation, skeleton.
    Inspect,
    /// A level's layers (`crate::levelpage`), and the open one in the viewport.
    Level,
    /// Browse / inspect / edit a Mercenaries 2 `.profile`. A rail-sibling of Inspect: the
    /// `mercs2_formats::save` reader, the `save_lua` AST and the `save_write` writer are the
    /// backbone; the panel in `src/saves.rs` is their UI front end.
    Saves,
    /// Author a mod: conform an import onto a donor template, place hardpoints, publish a patch WAD.
    Mods,
    /// Retarget a Source-rigged (ValveBiped / Mixamo / Unreal) import onto a Mercs2 HIER skeleton.
    Skeleton,
    /// The Depot (`crate::depotpage`): the modder's own items, Draft or Ready, in one workspace
    /// folder. A Shipment packages copies of them (`docs/modernization/workshop_pages/depot.md`).
    Depot,
    /// The Shipment accumulator: the contribution queue, what each one touches, the linter, and the
    /// build. Every domain's edits land in the same Shipment, so this is where it is assembled.
    Quartermaster,
    /// Where the game and the reference bundle live — the two paths the tool cannot discover for
    /// itself on every platform. Last on the rail: configuration, not an authoring surface.
    Settings,
    /// The running game (`crate::live`). Pinned to the rail's foot, above Log, with a dot saying
    /// whether the game answers.
    Live,
    /// **A domain** (Plan 02 §C): one of six curated lenses over the catalog. A single variant
    /// rather than six, so each dispatch site gains ONE arm, not six. A domain page IS Inspect
    /// with a lens-filtered navigator — the viewport, inspector cards and verbs all read the same
    /// loaded preview, so browsing here is browsing there, narrowed to what the domain governs.
    Domain(crate::domain::Domain),
}

impl Workbench {
    /// The rail. Mods and Skeleton are NOT peers here.
    ///
    /// Plan 02: *"'Mods' as a page disappears … Sandbox / Skeleton dissolve into craft surfaces,
    /// not top-level peers."* They are craft — they act on ONE contribution — so they are entered
    /// from the Shipment page and return to it, rather than being places you navigate to and then
    /// have to remember what you were assembling.
    const ALL: [Workbench; 9] = [
        Workbench::Inspect,
        Workbench::Level,
        Workbench::Saves,
        Workbench::Domain(crate::domain::Domain::Driving),
        Workbench::Domain(crate::domain::Domain::Missions),
        Workbench::Domain(crate::domain::Domain::Systems),
        Workbench::Depot,
        Workbench::Quartermaster,
        Workbench::Settings,
    ];

    /// The domains Inspect offers as Lenses: those that browse models and are not rail pages.
    fn lenses() -> Vec<crate::domain::Domain> {
        crate::domain::Domain::ALL
            .into_iter()
            .filter(|d| d.browses_models() && !Workbench::ALL.contains(&Workbench::Domain(*d)))
            .collect()
    }

    /// The rail's foot cell that opens the log; it is not a page, so it has no variant.
    const LOG_LABEL: &'static str = "Log";

    /// The rail entry this page lights: a bench works on one Shipment contribution, so it lights
    /// Shipment; a page reached from Inspect lights Inspect.
    fn rail_entry(self) -> Workbench {
        match self {
            Workbench::Mods | Workbench::Skeleton => Workbench::Quartermaster,
            other => other,
        }
    }

    /// A domain page reuses Inspect's centre viewport, inspector cards and verbs — it is Inspect with
    /// a lens-filtered navigator. This is the single predicate that keeps those three surfaces shared.
    fn inspect_like(self) -> bool {
        matches!(self, Workbench::Inspect | Workbench::Domain(_))
    }

    /// A craft surface reached from a contribution, rather than from the rail.
    fn is_craft(self) -> bool {
        matches!(self, Workbench::Mods | Workbench::Skeleton)
    }
    /// Does this page put the 3D viewport in the centre?
    ///
    /// Drives the viewport HUD chips. It used to be spelled `wb != Quartermaster` at the one call
    /// site, so the moment a SECOND page stopped owning the viewport the "ORBIT" chip started
    /// painting over that page's heading — which is exactly what Settings then did.
    fn has_viewport(self) -> bool {
        match self {
            // Saves composes its own centre (hero card + HUD overlays + progression tabs) rather
            // than painting over the 3D viewport, so the HUD chips stay suppressed here.
            Workbench::Quartermaster | Workbench::Depot | Workbench::Settings | Workbench::Saves | Workbench::Live => {
                false
            }
            // A model-browsing domain shows the loaded model; audio/missions/systems do not.
            Workbench::Domain(d) => d.browses_models(),
            _ => true,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Workbench::Inspect => "Inspect",
            Workbench::Level => "Level",
            Workbench::Saves => "Saves",
            Workbench::Mods => "Mods",
            Workbench::Skeleton => "Skeleton",
            Workbench::Depot => "Depot",
            Workbench::Quartermaster => "Shipment",
            Workbench::Settings => "Settings",
            Workbench::Live => "Live",
            Workbench::Domain(d) => d.label(),
        }
    }
    /// The rail glyph. A METHOD, not a parallel array: the rail used to index a 6-entry `icons`
    /// list with the position in `ALL`, which has 4 — so trimming `ALL` silently gave Shipment the
    /// Mods glyph and Settings the Skeleton one. Keyed off the variant, that cannot happen.
    fn icon(self) -> crate::gui::theme::RailIcon {
        match self {
            Workbench::Inspect => crate::gui::theme::RailIcon::Inspect,
            Workbench::Level => crate::gui::theme::RailIcon::Level,
            Workbench::Saves => crate::gui::theme::RailIcon::Saves,
            Workbench::Mods => crate::gui::theme::RailIcon::Mods,
            Workbench::Skeleton => crate::gui::theme::RailIcon::Skeleton,
            Workbench::Depot => crate::gui::theme::RailIcon::Depot,
            Workbench::Quartermaster => crate::gui::theme::RailIcon::Quartermaster,
            Workbench::Settings => crate::gui::theme::RailIcon::Settings,
            Workbench::Live => crate::gui::theme::RailIcon::Live,
            Workbench::Domain(d) => d.rail_icon(),
        }
    }
    /// The command-bar breadcrumb verb.
    fn verb(self) -> &'static str {
        match self {
            Workbench::Inspect => "Inspecting",
            Workbench::Level => "Level",
            Workbench::Saves => "Saves",
            Workbench::Mods => "Fit to donor",
            Workbench::Skeleton => "Retarget rig",
            Workbench::Depot => "Depot",
            Workbench::Quartermaster => "Shipment",
            Workbench::Settings => "Settings",
            Workbench::Live => "Live",
            Workbench::Domain(d) => d.label(),
        }
    }
}

/// Copy to Shipment, from the Depot or the Level page: the item at `dir` of the workspace `root` into the
/// Shipment `qm` has open ([`crate::depot::copy_to_open`]). What happened, for the status line.
fn copy_to_shipment(
    qm: &mut crate::quartermaster::Panel,
    names: Option<&mercs2_quartermaster::names::NameTable>,
    root: Option<&std::path::Path>,
    dir: &std::path::Path,
) -> Result<String, String> {
    let root = root.ok_or("the Depot workspace is not set: choose one in Settings, Depot workspace")?;
    let item = crate::depot::load_item(root, dir, names);
    let at = crate::saves::rfc3339_utc_now()?;
    let (shipment, files) = crate::depot::copy_to_open(qm, names, &item, at)?;
    Ok(format!("{} copied into {} ({files} file(s) in its src/)", item.name, shipment.display()))
}

/// Settings › Depot workspace › Choose folder…: pick a folder, check it is a readable folder, and
/// save it. `None` when the picker was cancelled. A folder that fails the check, or a settings file
/// that cannot be written, leaves the saved workspace as it was.
fn choose_depot_dir(cfg: &mut crate::settings::Settings) -> Option<Result<String, String>> {
    let p = crate::settings::pick_depot_dir()?;
    let desc = match crate::depot::check_root(&p) {
        Ok(d) => d,
        Err(e) => return Some(Err(e)),
    };
    let mut next = cfg.clone();
    next.depot_dir = Some(p.clone());
    Some(match next.save() {
        Ok(f) => {
            *cfg = next;
            Ok(format!("Depot workspace {} ({desc}); saved to {}.", p.display(), f.display()))
        }
        Err(e) => Err(format!("Could not save: {e}")),
    })
}

/// The page that implements a bench: Retarget is the Skeleton workbench, Fit the Mods one.
fn bench_page(bench: crate::quartermaster::Craft) -> Workbench {
    match bench {
        crate::quartermaster::Craft::Rig => Workbench::Skeleton,
        crate::quartermaster::Craft::Conform => Workbench::Mods,
    }
}

/// A section of the Settings page.
///
/// Settings used to render its whole form INSIDE the navigator, which left the centre and the
/// inspector deliberately registered and empty — two blank panels on the one page that had nothing
/// to put in them. It now behaves like every other page: the navigator lists, the centre holds the
/// subject, and the inspector is simply not registered here (see the `wb != Settings` guard on it).
#[derive(PartialEq, Clone, Copy, Debug)]
pub(crate) enum SettingsSection {
    Game,
    Data,
    Shipments,
    Depot,
    Shortcuts,
    About,
}

impl SettingsSection {
    pub(crate) const ALL: [SettingsSection; 6] = [
        SettingsSection::Game,
        SettingsSection::Data,
        SettingsSection::Shipments,
        SettingsSection::Depot,
        SettingsSection::Shortcuts,
        SettingsSection::About,
    ];
    pub(crate) fn label(self) -> &'static str {
        match self {
            SettingsSection::Game => "Game archive",
            SettingsSection::Data => "Reference data",
            SettingsSection::Shipments => "Shipments library",
            SettingsSection::Depot => "Depot workspace",
            SettingsSection::Shortcuts => "Shortcuts",
            SettingsSection::About => "About & diagnostics",
        }
    }
    pub(crate) fn blurb(self) -> &'static str {
        match self {
            SettingsSection::Game => "Which install the tool reads",
            SettingsSection::Data => "Hash-to-name bundle",
            SettingsSection::Shipments => "Where built Shipments go",
            SettingsSection::Depot => "Where your drafts live",
            SettingsSection::Shortcuts => "Keys this window answers",
            SettingsSection::About => "Versions and resolved paths",
        }
    }
}

/// Every key this window answers, for the Settings page to print.
///
/// Kept here beside the `match code` that implements them. It is a hand-maintained mirror, which is
/// a real cost — but the alternative was what existed before: shortcuts discoverable only by
/// pressing keys, since the verb bar names a handful and the rest are buried in an event handler.
const SHORTCUTS: &[(&str, &str)] = &[
    ("Esc", "Quit (or close the texture plate)"),
    ("Enter", "Load the selected asset"),
    ("F3", "View the preview's textures"),
    ("F4", "Next animation clip"),
    ("F10", "Export the preview (OBJ + textures)"),
    ("F11", "Cycle LOD tier"),
    ("Space", "Play / pause the clip"),
    (", / .", "Previous / next clip"),
    ("\\", "Stop the clip"),
    ("[ / ]", "Cycle draw groups"),
    ("Drag / Shift-drag", "Orbit / pan"),
];

/// The Library's "act on this asset" menu — ONE implementation, used by the browser row and by the
/// inspector heading.
///
/// Those two were separate copies, and they had drifted: the heading offered
/// `Export (OBJ + textures)` and nothing else, while the row offered load/place/export. Neither had
/// been touched since before Shipments existed, so the only verb the Library offered for an asset
/// was to write it to disk as OBJ — Plan 02's *"edit in \<domain\> / start a Shipment from this"*
/// had no implementation, and there was **no code path from an Inspect selection into `qm` at all**.
///
/// Export stays: it is asset extraction and independently useful. It is just no longer the only
/// thing you can do with an asset.
///
/// What it offers follows the asset ([`crate::quartermaster::Subject`]): a model's load, export and
/// benches, a texture's plate, or — for every other kind — `preview`, the row's own click. The
/// Shipment routes are the kinds that take that subject; a subject no kind takes offers none.
fn asset_menu(
    ui: &mut egui::Ui,
    hash: u32,
    label: &str,
    subject: crate::quartermaster::Subject,
    preview: Option<Act>,
    actions: &mut Vec<Act>,
) {
    use crate::gui::theme;
    use crate::quartermaster::Subject;
    ui.label(theme::disp_text(label.to_uppercase(), theme::style_eyebrow(), theme::BRASS));
    ui.separator();

    if subject == Subject::Texture {
        if ui.add(egui::Button::new("View plate").shortcut_text("Enter")).clicked() {
            actions.push(Act::LoadTexture(hash, label.to_string()));
            ui.close();
        }
    } else if !matches!(subject, Subject::Model { .. }) {
        if let Some(p) = preview {
            if ui.add(egui::Button::new("Preview").shortcut_text("Enter")).clicked() {
                actions.push(p);
                ui.close();
            }
        }
    } else {
        if ui.add(egui::Button::new("Load in viewport").shortcut_text("Enter")).clicked() {
            actions.push(Act::LoadModelHash(hash, label.to_string()));
            ui.close();
        }
        if ui.add(egui::Button::new("Export\u{2026}").shortcut_text("F10")).clicked() {
            actions.push(Act::OpenExport(hash, label.to_string()));
            ui.close();
        }
        ui.separator();
        // A bench borrows this model — its rig, materials and state machine — and writes a NEW
        // contribution; the asset itself is never the thing written.
        ui.label(theme::disp_text("Use as a donor \u{b7} never overwritten".to_uppercase(), theme::style_eyebrow(), theme::FAINT));
        let benches = [
            (crate::quartermaster::Craft::Rig, "Retarget a rig onto this", "opens the Retarget bench \u{b7} writes a wearable outfit in your Shipment"),
            (crate::quartermaster::Craft::Conform, "Fit an import to this", "opens the Fit bench \u{b7} writes a new model in your Shipment"),
        ];
        for (bench, title, what) in benches {
            let mut job = egui::text::LayoutJob::default();
            job.append(title, 0.0, egui::TextFormat::simple(theme::font(&egui::TextStyle::Button), theme::TX));
            job.append(&format!("\n{what}"), 0.0, egui::TextFormat::simple(theme::font(&egui::TextStyle::Small), theme::DIM));
            if ui.add(egui::Button::new(job)).clicked() {
                actions.push(Act::Bench(bench, hash, label.to_string()));
                ui.close();
            }
        }
    }
    ui.separator();

    // The routing that did not exist. A shipped asset becomes a DONOR or a TARGET — never the
    // thing written — so no entry here can produce a destructive contribution.
    let routes = crate::quartermaster::routes_for(subject);
    if !routes.is_empty() {
        ui.menu_button("New Depot item from this", |ui| {
            for (kind, what) in routes {
                if ui.button(*what).clicked() {
                    actions.push(Act::NewDepotItem(kind, hash, label.to_string()));
                    ui.close();
                }
            }
        });
        if ui.button("Start a Shipment from this\u{2026}").clicked() {
            actions.push(Act::StartShipment(label.to_string(), subject));
            ui.close();
        }
        ui.separator();
    }
    if ui.button("Copy name").clicked() {
        ui.ctx().copy_text(label.to_string());
        ui.close();
    }
    if ui.button(format!("Copy hash 0x{hash:08X}")).clicked() {
        ui.ctx().copy_text(format!("0x{hash:08X}"));
        ui.close();
    }
    // What you would paste into a manifest — a NAME where one is known, because a hash is one-way
    // and a manifest full of them cannot be reviewed (the M0130 preference, offered up front).
    if ui.button("Copy as manifest reference").clicked() {
        ui.ctx().copy_text(label.to_string());
        ui.close();
    }
}

/// One animation clip, as the Anims tab's inspector shows it.
#[derive(Clone, Debug)]
pub(crate) struct ClipInfo {
    /// The animgroup block that lists it, and the stack WAD it was found in.
    pub block: u16,
    pub wad: String,
    /// The Havok class it is stored as, and whether its frames decode.
    pub codec: &'static str,
    pub decoded: bool,
    pub duration: f32,
    pub frames: usize,
    /// Its binding: one bone name-hash per transform track (the `trnm` list).
    pub bones: Vec<u32>,
    /// A `MANM` material animation (no Havok packfile, no bones): its decoded tracks.
    pub material: Option<mercs2_formats::manm::MaterialAnim>,
}

/// Read clip `hash`'s binding and header from the first stack WAD (last-opened first) whose
/// animgroups list it; a container with no Havok packfile is decoded as a `MANM` material
/// animation. An error names why: no animgroup lists it, or what is there does not decode.
pub(crate) fn clip_info(w: &mut WadStack, hash: u32) -> Result<ClipInfo, String> {
    use mercs2_formats::anim::AnimType;
    for i in (0..w.wads.len()).rev() {
        let wad_name = std::path::Path::new(&w.labels[i])
            .file_name()
            .map_or_else(|| w.labels[i].clone(), |f| f.to_string_lossy().into_owned());
        let ix = game_world::clip_index(&mut w.wads[i]);
        let Some(e) = ix.clips.iter().find(|c| c.name_hash == hash) else { continue };
        let (block, bones) = (e.block, e.bones.clone());
        let data = wad::decompress_block_index(&mut w.wads[i], block)?;
        let ag = mercs2_formats::animgroup::parse_animgroup(&data).map_err(|e| format!("block {block}: {e}"))?;
        let c = ag.clips.iter().find(|c| c.name_hash == hash).ok_or_else(|| format!("block {block} no longer lists 0x{hash:08X}"))?;
        if c.havok_len == 0 {
            let m = c
                .container(&data)
                .and_then(mercs2_formats::manm::parse_material_anim)
                .map_err(|e| format!("{wad_name} block {block}: {e}"))?;
            return Ok(ClipInfo {
                block,
                wad: wad_name,
                codec: "MANM material animation",
                decoded: true,
                duration: 0.0,
                frames: 0,
                bones,
                material: Some(m),
            });
        }
        let clip = c
            .packfile(&data)
            .and_then(|pk| mercs2_formats::anim::parse_anim(pk))
            .map_err(|e| format!("{wad_name} block {block}: {e}"))?;
        let codec = match clip.anim_type {
            AnimType::Interleaved => "interleaved",
            AnimType::Wavelet => "wavelet",
            AnimType::Delta => "delta-compressed",
            AnimType::Spline => "spline-compressed",
        };
        return Ok(ClipInfo { block, wad: wad_name, codec, decoded: clip.decoded, duration: clip.duration, frames: clip.num_frames, bones, material: None });
    }
    Err(format!("no animgroup of the stack lists 0x{hash:08X}"))
}

/// Why clip `hash` gave the loaded model nothing to play: its frames do not decode, it binds no bone
/// of `hier`, or it did not read — from what the Anims tab read of it; the binding's own message for
/// a clip it has not read.
fn unplayable(infos: &HashMap<u32, Result<ClipInfo, String>>, hash: u32, label: &str, hier: &[u32]) -> String {
    match infos.get(&hash) {
        Some(Ok(i)) if i.material.is_some() => format!("{label} is a material animation: it drives material values, not bones"),
        Some(Ok(i)) if !i.decoded => format!("{label} is {}: its frames are not decoded", i.codec),
        Some(Ok(i)) => {
            let n = i.bones.iter().filter(|b| hier.contains(b)).count();
            format!("{label} binds {n} of its {} bones on this model", i.bones.len())
        }
        Some(Err(e)) => format!("{label}: {e}"),
        None => format!("clip {label} is not in any animgroup bound to this rig"),
    }
}

/// The hero picker: the models a hero can be, ranked by how many of `want`'s bones their skeleton
/// holds; `then` is the clip to play once a hero is chosen.
pub(crate) struct HeroPicker {
    /// What the hero is being chosen for ("clip ALL01_…"), and its bone hashes.
    pub what: String,
    pub want: Vec<u32>,
    pub filter: String,
    pub then: Option<(u32, String)>,
}

/// What a catalog row of `kind` is, for routing it into a Shipment ([`asset_menu`]).
fn subject_of(kind: Kind, r: &crate::index::AssetRow) -> crate::quartermaster::Subject {
    use crate::quartermaster::Subject;
    use mercs2_formats::types::{TYPE_ID_EFFECT, TYPE_ID_STRINGDB};
    match kind {
        Kind::Model => Subject::Model { character: r.category() == "Character" },
        Kind::Texture => Subject::Texture,
        Kind::Animation => Subject::Animation,
        Kind::Effect if r.type_id == TYPE_ID_EFFECT => Subject::Effect,
        Kind::Text if r.type_id == TYPE_ID_STRINGDB => Subject::StringTable,
        _ => Subject::Other,
    }
}

/// The subject of the model row `label` of `hash` (a kit-template row shares its kit's hash, so the
/// label picks it out).
fn model_subject(index: &AssetIndex, hash: u32, label: &str) -> crate::quartermaster::Subject {
    let character = index
        .models()
        .iter()
        .find(|r| r.hash == hash && r.label() == label)
        .is_some_and(|r| r.category() == "Character");
    crate::quartermaster::Subject::Model { character }
}

/// The context menu for a world-state LAYER — the World domain's second subject.
///
/// A layer is never a donor or a render target, so it gets its own menu (not [`asset_menu`]): it can
/// only be switched on (`activate_layer`) or have its placements moved (`edit_world`). Both route the
/// layer by NAME through the same `Act::NewDepotItem` path assets use — `seeded` seeds the layer
/// field from the label, so the resulting contribution names this exact layer.
///
/// A layer known only by its hash has no routes: neither the path search nor `MarkForAddition` can
/// resolve a hash.
fn layer_menu(ui: &mut egui::Ui, hash: u32, label: &str, named: bool, actions: &mut Vec<Act>) {
    use crate::gui::theme;
    ui.label(theme::disp_text(label.to_uppercase(), theme::style_eyebrow(), theme::BRASS));
    ui.separator();
    if named {
        ui.menu_button("New Depot item from this", |ui| {
            for (kind, what) in crate::quartermaster::routes_for_layer() {
                if ui.button(*what).clicked() {
                    actions.push(Act::NewDepotItem(kind, hash, label.to_string()));
                    ui.close();
                }
            }
        });
        ui.separator();
    }
    if ui.button("Copy name").clicked() {
        ui.ctx().copy_text(label.to_string());
        ui.close();
    }
    if ui.button(format!("Copy hash 0x{hash:08X}")).clicked() {
        ui.ctx().copy_text(format!("0x{hash:08X}"));
        ui.close();
    }
}

/// Resolve HIER node-name hashes to names from `names` — the full map [`crate::index::load_all_names`]
/// returns (the GUI's `AssetIndex::names`, or the headless modes' own load). A hash the map does
/// not hold is absent from the result.
fn resolve_node_names(
    hashes: &[u32],
    names: &std::collections::HashMap<u32, String>,
) -> std::collections::HashMap<u32, String> {
    hashes.iter().filter_map(|h| names.get(h).map(|n| (*h, n.clone()))).collect()
}

/// The donor pool: EVERY named model, grouped by the Library's category — not just vehicles.
///
/// Plan 02: *"Delete the vehicle-only donor navigator — any host, not just vehicles."* A prop, a
/// building or a character is as valid a host to conform an import onto as a truck, and the old
/// vehicle-only filter simply made those hosts unreachable. Grouping by `AssetRow::category()`
/// subsumes the old behaviour — vehicles still break out by class — while adding every other host,
/// in `CATEGORY_ORDER`. `filter` narrows the pool to a domain's lens when one is active (Systems and
/// the domain pages), or takes everything when it is `None`. Unnamed rows are skipped: you cannot
/// pick a host you cannot name.
fn build_donor_inventory(
    index: &crate::index::AssetIndex,
    filter: Option<crate::domain::Domain>,
) -> Vec<(&'static str, Vec<(u32, String)>)> {
    let mut map: std::collections::HashMap<&'static str, Vec<(u32, String)>> = Default::default();
    for r in &*index.models() {
        if r.name.is_none() {
            continue;
        }
        if filter.map(|d| d.model_lens(r)).unwrap_or(true) {
            map.entry(r.category()).or_default().push((r.hash, r.label()));
        }
    }
    let mut out = Vec::new();
    for &c in crate::index::CATEGORY_ORDER {
        if let Some(mut rows) = map.remove(c) {
            rows.sort_by(|a, b| a.1.cmp(&b.1));
            out.push((c, rows));
        }
    }
    out
}

/// Whether `r` shows under Inspect's Lens `lens` (`None` = All).
fn in_lens(lens: Option<crate::domain::Domain>, r: &crate::index::AssetRow) -> bool {
    lens.map_or(true, |d| d.model_lens(r))
}

/// The keys that queue the same Act wherever they are pressed — the ones [`SHORTCUTS`] lists that
/// need nothing but the key. `, / .` step the clip and are kept out of the filter charset for it.
fn shortcut_act(code: KeyCode) -> Option<Act> {
    Some(match code {
        KeyCode::F3 => Act::TexOfPreview,
        KeyCode::F4 | KeyCode::Period => Act::ClipNav(1),
        KeyCode::Comma => Act::ClipNav(-1),
        KeyCode::Backslash => Act::ClipStop,
        KeyCode::Space => Act::PlayPause,
        KeyCode::F11 => Act::TierNext,
        _ => return None,
    })
}

/// Inspect's header crumb after `INSPECTING`: the tab, then the Lens (the Models tab with a Lens
/// on), then the loaded model.
fn inspect_crumb(kind: Kind, lens: Option<crate::domain::Domain>, loaded: Option<&str>) -> Vec<String> {
    let mut crumb = vec![kind.short().to_string()];
    if let (Kind::Model, Some(d)) = (kind, lens) {
        crumb.push(d.label().to_string());
    }
    if let Some(m) = loaded {
        crumb.push(m.to_string());
    }
    crumb
}

/// The group header a model row lists under: its faction under a Lens
/// (`AssetRow::faction_group`), its category with All.
fn list_group(
    r: &crate::index::AssetRow,
    lens: Option<crate::domain::Domain>,
    faction_labels: &HashMap<u32, String>,
) -> String {
    match lens {
        Some(_) => r.faction_group(faction_labels),
        None => r.category().to_uppercase(),
    }
}

/// The browser list: indices into `rows` (one `kind`'s rows) that pass the Lens (Models only) and
/// the name filter, in display order.
fn filter_rows(
    rows: &[crate::index::AssetRow],
    kind: Kind,
    filter: &str,
    lens: Option<crate::domain::Domain>,
    faction_labels: &HashMap<u32, String>,
) -> Vec<usize> {
    let f = filter.to_ascii_lowercase();
    let mut v: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| kind != Kind::Model || in_lens(lens, r))
        .filter(|(_, r)| f.is_empty() || r.label().to_ascii_lowercase().contains(&f))
        .map(|(i, _)| i)
        .collect();
    // Models list groups — by faction under a Lens, alphabetically; by category with All
    // (vehicles-by-class → characters → buildings → …) — then name within a group; textures stay in
    // the plain name order `apply_names` set.
    if kind == Kind::Model {
        match lens {
            Some(_) => v.sort_by(|&a, &b| {
                list_group(&rows[a], lens, faction_labels)
                    .cmp(&list_group(&rows[b], lens, faction_labels))
                    .then_with(|| rows[a].label().cmp(&rows[b].label()))
            }),
            None => v.sort_by(|&a, &b| {
                crate::index::category_order(rows[a].category())
                    .cmp(&crate::index::category_order(rows[b].category()))
                    .then_with(|| rows[a].label().cmp(&rows[b].label()))
            }),
        }
    }
    // ANIMS and FACEFX list by their naming conventions, UI by what opens each movie
    // (`index::row_group`): header, then the rows with no sub-group, then each sub-group, then name.
    if name_grouped(kind) {
        let key = |i: usize| {
            let g = crate::index::row_group(kind, rows[i].name.as_deref());
            let rank = crate::index::name_group_rank(&g.header).0;
            (rank, g.header, g.sub.map(|s| s.to_ascii_lowercase()), rows[i].label().to_ascii_lowercase())
        };
        v.sort_by_cached_key(|&i| key(i));
    }
    v
}

/// How far a sub-group's header and rows sit in from its group's.
const SUB_INDENT: f32 = 12.0;

/// Whether `kind`'s browser list groups by `index::row_group`.
fn name_grouped(kind: Kind) -> bool {
    matches!(kind, Kind::Animation | Kind::FaceFx | Kind::UiGfx)
}

/// The overlay WADs opened ON TOP of `base`, in load order — the game's own patch mechanism: the
/// `vz-patch.wad` beside it (when `auto_patch` and it exists), then `extra` (every `--overlay`). A
/// later archive's asset wins over an earlier one's.
pub fn overlays_for(base: &str, auto_patch: bool, extra: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if auto_patch {
        let auto = std::path::Path::new(base).with_file_name("vz-patch.wad");
        if auto.is_file() {
            out.push(auto.to_string_lossy().into_owned());
        }
    }
    out.extend(extra.iter().filter(|o| !out.contains(o)).cloned().collect::<Vec<_>>());
    out
}

/// The mod publisher's default output: next to the base wad, NEVER vz-patch.wad (that's the DLC
/// port's file).
fn mod_out_beside(base: &str) -> String {
    std::path::Path::new(base)
        .parent()
        .map(|d| d.join("vz-mod.wad"))
        .unwrap_or_else(|| std::path::PathBuf::from("vz-mod.wad"))
        .to_string_lossy()
        .into_owned()
}

/// Everything opened from the game archive: built on the boot thread, so the loading screen keeps
/// animating while a 2.5 GB archive's index is read.
struct Archive {
    wadpath: String,
    overlays: Vec<String>,
    w: WadStack,
    /// The catalog, without names (the bundle half of the boot brings those).
    index: AssetIndex,
    anim_sel: Option<AnimSelector>,
    /// The game's own shell plate (shell.wad): the browse backdrop.
    shell_plate: Option<mercs2_formats::texture::TextureData>,
    /// The Loading.wad gold skull: the loading screen's art.
    boot_skull: Option<mercs2_formats::texture::TextureData>,
    /// The retail pixel shaders' samplers (`shader3.bin` beside the archive): what each material
    /// texture slot binds, for the scene and the offscreen renderer.
    pixel_samplers: mercs2_formats::shader_registrations::PixelSamplers,
    /// The levels found beside the base, the base's own first.
    levels: Vec<crate::levels::Level>,
    /// The level Inspect lists, when it is not the base's.
    level: Option<crate::levels::Level>,
}

/// The level picker: the level chosen in place of the open one.
fn level_picker(ui: &mut egui::Ui, levels: &[crate::levels::Level], level: &Option<crate::levels::Level>) -> Option<String> {
    let open = level.as_ref().map_or(levels[0].name.as_str(), |l| l.name.as_str());
    let mut chosen = None;
    egui::ComboBox::from_id_salt("level-picker").selected_text(open).show_ui(ui, |ui| {
        for l in levels {
            if ui.selectable_label(l.name == open, &l.name).clicked() && l.name != open {
                chosen = Some(l.name.clone());
            }
        }
    });
    chosen
}

/// The source index of `level`'s WAD in the stack.
fn level_source(w: &WadStack, level: &Option<crate::levels::Level>) -> Option<usize> {
    let l = level.as_ref()?;
    w.labels.iter().position(|p| std::path::Path::new(p) == l.wad)
}

/// Open the game archive at `wadpath` with `overlays` and `wanted`, a level to mount over them when
/// it is not the base's, and build its catalog.
fn open_archive(wadpath: &str, overlays: &[String], wanted: Option<&str>) -> Result<Archive, String> {
    let levels = crate::levels::found(std::path::Path::new(wadpath), overlays)?;
    let level = match wanted {
        Some(name) => Some(crate::levels::pick(&levels, name)?.clone()).filter(|l| l.wad != std::path::Path::new(wadpath)),
        None => None,
    };
    let mut overlays = overlays.to_vec();
    if let Some(l) = &level {
        let path = l.wad.to_string_lossy().into_owned();
        // The stack reads last-opened first, so the level goes on top whichever way it got here.
        overlays.retain(|o| *o != path);
        overlays.push(path);
    }
    let overlays = &overlays;
    let mut w = WadStack::open(wadpath, overlays).map_err(|e| format!("cannot open {wadpath}: {e}"))?;
    // The catalog builds here (hashes only); names land later through `apply_names`.
    let mut index = AssetIndex::build(&w.wads, &w.side, HashMap::new());
    index.level_src = level_source(&w, &level);
    // The world's templates: each spawn template that picks a character-kit outfit gets its own
    // catalog row ("Jungle Elite", "VZ Sniper", …). Required — the catalog is wrong without them.
    let kit_templates = load_kit_templates(&mut w)
        .map_err(|e| format!("cannot read the world's templates (worldentity): {e}"))?;
    let kit_rows = index.add_kit_templates(&kit_templates);
    eprintln!(
        "[workshop] catalog: {} models ({kit_rows} kit template rows), {} textures ({} wad(s))",
        index.models().len(),
        index.textures().len(),
        w.wads.len()
    );
    // The resident AnimationLookup — the per-character clip resolver (parsed once). None on a
    // WAD without it; the preview then falls back to generic rig-matched clips.
    let anim_sel = w.anim_selector();
    if anim_sel.is_none() {
        eprintln!("[workshop] AnimationLookup not found — character-specific clips unavailable");
    }
    let shell_plate = match wad::shell_loading_plate(wadpath) {
        Ok(td) => Some(td),
        Err(e) => {
            eprintln!("[workshop] shell plate unavailable ({e}); flat backdrop");
            None
        }
    };
    let boot_skull = std::path::Path::new(wadpath)
        .with_file_name("Loading.wad")
        .to_str()
        .and_then(|p| wad::open(p).ok())
        .and_then(|mut lw| {
            let h = mercs2_formats::hash::pandemic_hash_m2("global_loading_skull");
            wad::extract_texture(&mut lw, h).ok()
        });
    if boot_skull.is_none() {
        eprintln!("[workshop] Loading.wad skull unavailable; boot screen without icon");
    }
    let pixel_samplers = mercs2_engine::render::pixel_samplers(std::path::Path::new(wadpath))?;
    Ok(Archive {
        wadpath: wadpath.to_string(),
        overlays: overlays.to_vec(),
        w,
        index,
        anim_sel,
        shell_plate,
        boot_skull,
        pixel_samplers,
        levels,
        level,
    })
}

/// Everything the boot thread loads from the reference bundle.
struct BootData {
    /// The bundle it was loaded from (the downloaded copy when the boot downloaded it).
    home: PathBuf,
    names: HashMap<u32, String>,
    lua: Vec<(String, String, String)>,
    missions: crate::missions::Reference,
    audio_idx: crate::audioidx::AudioIndex,
    /// The bundle's Japanese face (`theme::read_cjk_font`).
    cjk_font: Vec<u8>,
    /// What the clip panel names unnamed table values with, or why it cannot (a released binary has
    /// no checkout to write into). Its home's names are already in `names`.
    namer: Result<crate::statenamer::StateNamer, String>,
    secs: f32,
}

use crate::settingspage::Which;

enum Boot {
    Prog(f32, &'static str),
    /// The game archive is open.
    Archive(Box<Archive>),
    /// The boot is over, with the reference bundle when it loaded one.
    Done(Option<Box<BootData>>),
    /// The archive or the bundle could not be loaded; Settings shows it on that chain.
    Failed(Which, String),
}

/// Start a boot: open `archive` (base and overlays) with level `level` when given, then load the
/// reference bundle when `data`. Messages arrive in that order; `Done` (or `Failed`) is the last.
fn spawn_boot(archive: Option<(String, Vec<String>)>, level: Option<String>, data: bool) -> std::sync::mpsc::Receiver<Boot> {
    let (tx, rx) = std::sync::mpsc::channel::<Boot>();
    std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        if let Some((wadpath, overlays)) = archive {
            let _ = tx.send(Boot::Prog(0.01, "asset catalog"));
            match open_archive(&wadpath, &overlays, level.as_deref()) {
                Ok(a) => {
                    let _ = tx.send(Boot::Archive(Box::new(a)));
                }
                Err(e) => {
                    let _ = tx.send(Boot::Failed(Which::Game, e));
                    return;
                }
            }
        }
        if !data {
            let _ = tx.send(Boot::Done(None));
            return;
        }
        let load = || -> Result<BootData, String> {
            let home = crate::index::require_data_home(&mut |f, stage| {
                let _ = tx.send(Boot::Prog(f, stage));
            })?;
            let mut names = crate::index::load_all_names_staged(|f, stage| {
                let _ = tx.send(Boot::Prog(f, stage));
            })?;
            // Names cracked since the bundle was packed live in the checkout's name home; a hash
            // the bundle already names keeps its name.
            let namer = crate::statenamer::StateNamer::open().and_then(|opened| {
                let (n, held) = opened.ok_or_else(crate::statenamer::StateNamer::no_checkout)?;
                for (h, s) in held {
                    names.entry(h).or_insert(s);
                }
                Ok(n)
            });
            let _ = tx.send(Boot::Prog(0.97, "Lua reference corpus"));
            let lua = crate::index::load_lua_corpus()?;
            // The Missions page's corpus index and palette: every script parsed and lifted
            // once, here rather than on the UI thread.
            let _ = tx.send(Boot::Prog(0.98, "Mission scripts"));
            let missions = crate::missions::Reference::build(&lua)?;
            Ok(BootData {
                // The captioned audio inventory — the Audio domain browses this (banks → clips
                // with captions).
                audio_idx: crate::audioidx::AudioIndex::load(&home)?,
                cjk_font: crate::gui::theme::read_cjk_font(&home)?,
                home,
                names,
                lua,
                missions,
                namer,
                secs: t0.elapsed().as_secs_f32(),
            })
        };
        let _ = tx.send(match load() {
            Ok(data) => Boot::Done(Some(Box::new(data))),
            Err(e) => Boot::Failed(Which::Data, e),
        });
    });
    rx
}

/// Where the window is: on Settings because a chain has no answer, loading, or ready.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Setup,
    Booting,
    Ready,
}

/// What the chains ask of the window, given what it has loaded.
#[derive(Debug, PartialEq)]
enum Next {
    /// Nothing changed.
    Stay,
    /// A chain has no answer: Settings, on that section.
    Setup(SettingsSection),
    /// Load: the archive at this path (base; overlays are derived), and/or the reference bundle.
    Boot { archive: Option<PathBuf>, data: bool },
}

/// Decide what the window does with `game` and `data` when it has `loaded_wad` and `loaded_data`
/// in. A reference chain with nothing set and nothing found boots too: the boot downloads it.
fn next_step(loaded_wad: Option<&std::path::Path>, loaded_data: Option<&std::path::Path>, game: &crate::chains::Chain, data: &crate::chains::Chain) -> Next {
    let Some(g) = game.in_use() else { return Next::Setup(SettingsSection::Game) };
    let d = data.in_use();
    if d.is_none() && !data.is_empty() {
        return Next::Setup(SettingsSection::Data);
    }
    let archive = (loaded_wad != Some(g)).then(|| g.to_path_buf());
    // A new archive reloads the bundle with it: every page that reads the corpus is reset with the
    // archive, and is filled again from one boot. With nothing set and nothing found, whatever is
    // loaded came from a source that is gone.
    let data = archive.is_some()
        || match d {
            Some(d) => loaded_data != Some(d),
            None => true,
        };
    if archive.is_none() && !data {
        Next::Stay
    } else {
        Next::Boot { archive, data }
    }
}

pub fn run(opts: Options) {
    let event_loop = EventLoop::new().expect("event loop");
    let mut app = mercs2_engine::app::LoopApp::new(move |event_loop: &ActiveEventLoop| open(opts, event_loop));
    event_loop.run_app(&mut app).expect("event loop run");
}

/// [`run`]'s start, on the running loop: opens the window, stands the workshop up, and returns the
/// frame handler.
fn open(opts: Options, event_loop: &ActiveEventLoop) -> impl FnMut(Event<()>, &ActiveEventLoop) {
    // The window comes FIRST. Nothing before it may set the platform's app object up (a native
    // picker here set the macOS app up ahead of winit's event loop, and winit then panicked), and a
    // chain with no answer opens on Settings instead of failing before there is a window.
    let window = Arc::new(
        event_loop
            .create_window(
                Window::default_attributes()
                    .with_title("Mercenaries 2 — workshop")
                    .with_inner_size(winit::dpi::LogicalSize::new(1440.0, 810.0)),
            )
            .expect("window"),
    );
    let mut scene = pollster::block_on(Scene::new(window.clone()));
    let mut world = World::new();
    // The scope the scene keeps Inspect's world's entities under.
    let world_scope = mercs2_engine::scene::WorldScope::new();
    // The Depot's own preview: its world, the model an open item shows, kept apart from Inspect's so
    // opening an item never replaces what Inspect shows.
    let mut depot_world = World::new();
    let depot_scope = mercs2_engine::scene::WorldScope::new();
    // A texture preview's still render: a world of its own, so a model drawn wearing a built texture
    // never shares an upload with the Depot's viewport or Inspect. The model it holds, and the id of
    // the render asked for and shown the spinner for one frame before it is drawn.
    let mut shot_world = World::new();
    let shot_scope = mercs2_engine::scene::WorldScope::new();
    let mut shot_drawn: Option<(u32, Entity)> = None;
    let mut shot_waiting: Option<String> = None;
    let mut depot_preview: Option<Preview> = None;
    // The layer an open world item builds, and the id of a view that did not read (not retried).
    let mut depot_layer: Option<DepotLayer> = None;
    let mut depot_layer_failed: Option<String> = None;
    // The terrain cell an open replace_terrain_cell item shows: the view's id, the cell's hash and its
    // entity; and the id of a view that did not draw (not retried).
    let mut depot_terrain: Option<(String, u32, Entity)> = None;
    let mut depot_terrain_failed: Option<String> = None;
    // The stand-in an open add_tiny_geometry item shows: the view's id, the model's hash and its
    // entity; and the id of a view that did not draw (not retried).
    let mut depot_tiny: Option<(String, u32, Entity)> = None;
    let mut depot_tiny_failed: Option<String> = None;
    // The effect an open effect item runs in the Depot's world: what it runs (`depotfx::Want`'s id
    // and frame) and its view; the atlas id and rectangles set on the Depot's world; the id of a want
    // that did not start (not retried); and the transport asked of it this frame.
    let mut depot_vfx: Option<(String, String, crate::vfxview::VfxView)> = None;
    let mut depot_vfx_atlas: Option<u64> = None;
    let mut depot_vfx_rects: HashMap<u32, mercs2_formats::fxdict::FxRect> = HashMap::new();
    let mut depot_vfx_failed: Option<String> = None;
    let mut depot_vfx_acts: Vec<crate::vfxview::VfxAct> = Vec::new();
    // `fx_time`: the time the Depot's effect is run to and held at once it starts.
    let mut depot_vfx_seek: Option<f32> = None;
    // The clip an open animation item plays on the Depot's hero; the hero last asked for (asked once,
    // so a model that does not load is not retried every frame); and the transport asked of it this
    // frame.
    let mut depot_anim: Option<DepotAnim> = None;
    let mut depot_anim_hero_asked: Option<u32> = None;
    let mut depot_anim_acts: Vec<crate::depotanim::AnimAct> = Vec::new();
    // `inspector_scroll`: the inspector held at this scroll offset, for a capture of what is below.
    let mut inspector_scroll: Option<f32> = None;
    // The inspector GUI (egui through the engine's overlay hook) + the frame's queued actions.
    let mut gui = crate::gui::Gui::new(scene.device(), scene.surface_format(), &window);
    let mut actions: Vec<Act> = Vec::new();

    // The two chains (`crate::chains`): where the game archive and the reference bundle come from.
    // Re-resolved whenever Settings changes a source.
    let mut game_chain = crate::chains::game(opts.wad_flag.as_deref());
    let mut data_chain = crate::chains::data();
    // What is loaded: the archive (base path, overlays) and the bundle's folder. Empty until a boot
    // brings them in; a changed chain is compared against these to decide what to reload.
    let mut wadpath = String::new();
    let mut overlays: Vec<String> = Vec::new();
    // The open archive's pixel-shader samplers (`Archive::pixel_samplers`), for the offscreen renderer.
    let mut pixel_samplers: Option<mercs2_formats::shader_registrations::PixelSamplers> = None;
    let mut loaded_data: Option<PathBuf> = None;
    // The archive-bound state, empty until the archive is open (`Boot::Archive` fills it).
    let mut clip_loader = ClipLoader::spawn(String::new(), Vec::new());
    let mut w = WadStack::empty();
    let mut index = AssetIndex::build(&[], &[], HashMap::new());
    let mut anim_sel: Option<AnimSelector> = None;
    // The clip panel's namer (`crate::statenamer`), its per-value name drafts, and whether the clip
    // list shows only clips with an unnamed table value.
    let mut state_namer: Result<crate::statenamer::StateNamer, String> = Err("the reference data is still loading".into());
    let mut name_drafts: HashMap<u32, String> = HashMap::new();
    let mut unnamed_only = false;
    // The game's own shell plate (shell.wad) as the workshop backdrop — the browse screen renders
    // through the engine's menu path over it until something is loaded into the 3D viewport.
    let mut shell_plate: Option<mercs2_formats::texture::TextureData> = None;
    // The base path and overlays of an archive chain answer.
    let stack_of = |p: &std::path::Path, auto_patch: bool, extra: &[String]| -> (String, Vec<String>) {
        let s = p.to_string_lossy().into_owned();
        let o = overlays_for(&s, auto_patch, extra);
        (s, o)
    };
    // The level asked for, and those found beside the archive. Inspect lists `level` when it is set.
    let mut level_want: Option<String> = opts.level.clone().or_else(|| crate::settings::load().level);
    let mut levels: Vec<crate::levels::Level> = Vec::new();
    let mut level: Option<crate::levels::Level> = None;
    // Where the window starts: loading both, or Settings on the chain with no answer.
    let first = next_step(None, None, &game_chain, &data_chain);
    let (mut phase, mut boot_rx) = match &first {
        Next::Boot { archive, data } => (
            Phase::Booting,
            Some(spawn_boot(archive.as_deref().map(|p| stack_of(p, opts.auto_patch, &opts.extra_overlays)), level_want.clone(), *data)),
        ),
        Next::Setup(_) => (Phase::Setup, None),
        Next::Stay => unreachable!("nothing is loaded at startup"),
    };
    // Set when Settings changed a source: the chains are re-resolved at the top of the next frame.
    let mut chains_dirty = false;
    // Set when the level picker chose: the same step reloads the archive with it.
    let mut level_dirty = false;
    // Decompiled-Lua reference corpus (path, content, lowercased) — loaded on the boot thread.
    let mut lua_corpus: Vec<(String, String, String)> = Vec::new();
    let mut boot_target = 0.02f32; // stage-start fraction from the loader thread
    let mut boot_shown = 0.0f32; // eased bar position
    let mut boot_stage: &'static str = "asset catalog";
    // The last boot's failure: which chain it belongs to and why. Settings shows that chain red
    // with the reason until the next boot starts.
    let mut boot_fail: Option<(Which, String)> = None;
    // Boots finished, and `--ui-state`'s capture waiting on a reload: (PNG, settle frames, the
    // boot count when it was asked).
    let mut boots_done: u32 = 0;
    let mut reload_capture: Option<(PathBuf, u32, u32)> = None;

    // Browser state.
    let mut kind = Kind::Model;
    // Inspect's Lens: the Models list narrowed to one domain (`None` = all models).
    let mut lens: Option<crate::domain::Domain> = None;
    let mut filter = String::new();
    let mut filtered: Vec<usize> = (0..index.rows(kind).len()).collect();
    let mut sel: usize = 0;
    // The asset list's last drawn selection, scroll offset and viewport height: a selection that
    // differs next frame is scrolled into view.
    let mut list_follow: (Option<usize>, (f32, f32)) = (None, (0.0, 0.0));
    // Group headers the user has collapsed in the model list — click a header to fold its rows
    // away so only the header line remains. Persists across frames; keyed by the header text (a
    // category, or a faction under a Lens) so it survives refilter/re-sort. Empty = everything
    // expanded (the default).
    let mut collapsed_cats: HashSet<String> = HashSet::new();

    // Viewport state.
    let mut preview: Option<Preview> = None;
    // The Fit bench's donor reference: the donor model drawn at the origin beside the import, as
    // `(model hash, its entity)`.
    let mut donor_ref: Option<(u32, Entity)> = None;
    // CPU-side store for models that do NOT live in a WAD: drag-drop imports.
    // Keyed by their synthetic hash; export sources geometry from here first.
    let mut imported: HashMap<u32, ModelData> = HashMap::new();
    // Skeleton highlighting: the bone row the pointer is over this frame (transient) + the
    // clicked/pinned one. Rendered as engine glow cards at the bone's POSED position.
    let mut sel_bone: Option<usize> = None;
    let mut tex_view: Option<TexView> = None;
    let mut lua_view: Option<crate::luaview::LuaView> = None;
    // Mod project (publish workbench M3): novel new-hash assets queued for packaging.
    let mut mod_items: Vec<crate::publish::NewModelItem> = Vec::new();
    let mut mod_name = String::new();
    let mut mod_donor: Option<(u32, String)> = None;
    let mut mod_group: usize = 0;
    // Output default: next to the base wad, NEVER vz-patch.wad (that's the DLC port's file). Set
    // when the archive opens (`mod_out_beside`).
    let mut mod_out = String::new();
    let mut publisher: Option<crate::publish::Publisher> = None;
    // In-flight background F10 export of a WAD asset (the heavy full-clip-decode path).
    let mut exporter: Option<Exporter> = None;
    // The open Export dialog, if any: what it exports and the name, format and folder chosen.
    let mut export_dialog: Option<ExportDialog> = None;
    // ── Conform transform (dedicated panel): interactively scale/rotate/place the imported mesh
    // against the donor template, baked into the export. `conform_live` drives the preview entity
    // from these fields so the placement is visible against the donor reference. ──
    let mut conform_scale: f32 = 1.0;
    let mut conform_t: [f32; 3] = [0.0, 0.0, 0.0];
    let mut conform_r: [f32; 3] = [0.0, 0.0, 0.0]; // XYZ euler degrees
    let mut conform_flip = false; // reverse winding on export (RH→LH); toggle if faces cull inside-out
    let mut conform_live = true;
    // Workbench: render a marker at EVERY HIER node of the previewed template so functional nodes
    // (rotor hub, skids, seat, tail, hardpoints) are visible spatial anchors to map geometry onto.
    let mut show_nodes = false;
    // ★HARDPOINT EDITOR. A vehicle's INTERACTION POINTS are HIER nodes named `hp_*` — hp_seat_lt is
    // the seat you enter at, hp_fx_exhaust_* the exhaust emitters, hp_wheel_* the suspension points,
    // hp_barreltip_a the muzzle. Conform a novel model at a different SIZE and these stay where the
    // DONOR's were: on a 2x tank the seat ends up 5.5 m in the air on the turret roof and the vehicle
    // simply cannot be entered. They must be RE-PLACED on the new model, which is a spatial job — so
    // do it here, on the model, instead of guessing coordinates.
    // `hp_edits[node] = new world position`; exported as `inject_parts --node-at <node>:<x>,<y>,<z>`.
    let mut show_hardpoints = true;
    let mut hp_edits: std::collections::BTreeMap<usize, [f32; 3]> = std::collections::BTreeMap::new();
    let mut hp_selected: Option<usize> = None;
    // node_hash -> resolved name, for the loaded template (hp_* names come from the bone-name list).
    let mut hp_names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    // The Quartermaster dock. Present beside every workbench, because edits from anywhere land in
    // the same Shipment — so the surface holding them cannot be a page you navigate away to.
    let mut qm = crate::quartermaster::Panel::default();
    // The Saves page's own state (a `.profile` currently selected, if any). Lives on the stack
    // beside `qm` so switching rails never discards it.
    let mut saves = crate::saves::Panel::default();
    // The Depot page's state: the workspace as last read, the selection, the filters. Read again
    // whenever Settings names another workspace (`depotpage::Panel::is_current`).
    let mut depot_page = crate::depotpage::Panel::default();
    // Per-hero `shot::HeroRenderer`s, keyed by model hash. Each one owns its own wgpu device
    // and keeps the pipeline + mesh / texture uploads warm, so an orbit drag re-renders in
    // ~10-30 ms instead of the ~1-2 s a fresh `shot::render` call would take. Dropped only
    // when the whole workshop exits.
    let mut hero_renderers: HashMap<u32, crate::shot::HeroRenderer> = HashMap::new();
    // The Missions blueprint editor's panel. One per app session — pan/zoom/selection survive the
    // navigator tab switching away and back, which the real workflow does constantly.
    let mut missions_panel = crate::missions::Panel::default();
    // The one debug session (the host takes one debug client): the Missions page drives it, the rail shows a
    // pause on every page. Owned here, so a page reset never drops the link and resumes the game.
    let mut debugger = crate::missions_debug::Debug::default();
    // Host-provided, like the game stack: the crate never reaches into the filesystem for it.
    let qm_names = mercs2_quartermaster::names::NameTable::find_from(
        &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
    )
    .or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().and_then(mercs2_quartermaster::names::NameTable::find_from))
    });
    // The open stack (base, then overlays), for the Shipment page and About. Set when the archive
    // opens.
    let mut qm_stack: Vec<String> = Vec::new();
    // Re-read when a boot brings a reference bundle in.
    let mut qm_corpus = crate::quartermaster::corpus_root();
    if let Some(dir) = opts.shipment.clone() {
        qm.open_shipment(&dir, qm_names.as_ref());
        eprintln!("[workshop] quartermaster: {}", qm.status_line(true));
    }
    // The active workbench (activity rail) + the vehicle inventory the Mods navigator lists as donor
    // templates (rebuilt when names/overlays change).
    // Asking for a Shipment IS asking for its page — landing on Inspect would hide what you opened.
    // A chain with no answer opens on Settings; the first boot to finish lands on `resume_wb`.
    let resume_wb = if opts.shipment.is_some() {
        Workbench::Quartermaster
    } else {
        Workbench::Inspect
    };
    let mut wb = if phase == Phase::Setup { Workbench::Settings } else { resume_wb };
    // Whether a boot has ever finished: a reload's boot returns to Settings, where it was asked for.
    let mut ever_ready = false;
    // Settings workbench: the saved document plus the outcome of the last action. `cfg_note` is the
    // ONLY feedback the page gives, so it carries the validation result (model count / name count),
    // never a bare "saved" — a settings page that cannot say what it just accepted is how a bad path
    // gets remembered and fails at the next launch instead of at the click.
    let mut cfg = crate::settings::load();
    let mut cfg_note: Option<Result<String, String>> = None;
    // The hero: the model the Anims and FaceFX tabs play on (saved in the settings), every model's
    // skeleton for ranking candidates (read on a worker the first time it is needed), the picker,
    // the clip the Anims tab shows, and each clip read so far.
    let mut hero: Option<crate::settings::Hero> = cfg.hero.clone();
    let mut skeletons: Option<crate::heroidx::Skeletons> = None;
    let mut skel_rx: Option<std::sync::mpsc::Receiver<crate::heroidx::Msg>> = None;
    let mut skel_progress: (f32, String) = (0.0, String::new());
    let mut skel_error: Option<String> = None;
    let mut hero_picker: Option<HeroPicker> = None;
    let mut anim_clip: Option<(u32, String)> = None;
    // FaceFX on the preview, opened from the FaceFX tab, and the wavebank clips by hash its takes'
    // voice lines are found by (read on a worker the first time a take plays).
    let mut face: Option<FacePlay> = None;
    // The layer open in the viewport, and the world's templates it reads, built the first time one
    // opens.
    let mut layer_view: Option<crate::layerview::LayerView> = None;
    // Layers shown beside the open one in the same 3D view, and those asked for beside it, being read.
    let mut layer_beside: Vec<crate::layerview::LayerView> = Vec::new();
    let mut level_beside_asked: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    // Layers shown beside to build again from the draft, after the job now running.
    let mut level_rebuilds: Vec<String> = Vec::new();
    // The Level page's outliner and the worker that reads its level.
    let mut level_page = crate::levelpage::Page::default();
    if let Some(g) = cfg.level_group.as_deref() {
        match crate::levelpage::GroupBy::named(g) {
            Some(g) => level_page.group = g,
            None => eprintln!("[settings] level_group {g:?} is not a grouping of the Level page"),
        }
    }
    level_page.want_state = cfg.level_state.clone();
    let mut level_states_ui = crate::levelstates::BoardUi::default();
    let mut level_compare_ui = crate::levelcompare::CompareUi::default();
    // The Level page's draft: the Depot item its edits land in, the board's state, the write or rebuild
    // running, the tool a drag in the 3D view uses, and the entity to select once its layer is in.
    let mut level_draft = crate::leveldraft::Draft::default();
    if let Some(d) = cfg.level_item.clone() {
        level_draft.open(d);
    }
    level_page.set_draft(draft_info(&level_draft, cfg.depot_dir.as_deref()));
    let mut level_draft_ui = crate::leveldraft::BoardUi::default();
    let mut level_draft_job: Option<std::sync::mpsc::Receiver<Result<crate::leveldraft::Done, String>>> = None;
    let mut level_tool = crate::layerview::Tool::default();
    let mut level_show = crate::layerview::Show::default();
    // The Level page's entity table under the 3D view: its height, set by a drag of its top edge.
    let mut level_table_height = 220.0_f32;
    let mut level_select_key: Option<u32> = None;
    // The source the Level page reads, as last shown.
    let mut level_shown: Option<crate::levelpage::Source> = None;
    // The Level page's world state in 3D, and whether its lights are the scene's.
    let mut level_world = crate::levelworld::StateWorld::default();
    let mut level_world_lit = false;
    if let Some(m) = cfg.level_mode.as_deref() {
        match crate::levelmap::Mode::named(m) {
            Some(m) => level_page.map_ui.mode = m,
            None => eprintln!("[settings] level_mode {m:?} is not a view of the Level page"),
        }
    }
    if let Some(g) = &cfg.level_grids {
        match crate::levelmap::switches(crate::levelmap::grid_labels(), g) {
            Ok(on) => level_page.map_ui.grids = on,
            Err(e) => eprintln!("[settings] level_grids: {e}"),
        }
    }
    if let Some(l) = &cfg.level_lenses {
        match crate::levelmap::switches(crate::levelmap::LENSES, l) {
            Ok(on) => level_page.map_ui.lenses = on,
            Err(e) => eprintln!("[settings] level_lenses: {e}"),
        }
    }
    // The VFX tab's open effect, and the atlas and `fxdict` every effect draws from: read on the first
    // open, and decoded once for the card's thumbnails.
    let mut vfx_view: Option<crate::vfxview::VfxView> = None;
    let mut vfx_rects: HashMap<u32, mercs2_formats::fxdict::FxRect> = HashMap::new();
    let mut vfx_atlas: Option<mercs2_formats::texture::TextureData> = None;
    let mut vfx_atlas_tex: Option<egui::TextureHandle> = None;
    let mut vfx_acts: Vec<crate::vfxview::VfxAct> = Vec::new();
    let mut layer_templates: Option<Result<crate::layerview::Templates, String>> = None;
    // A click on the viewport that did not drag: where it was pressed, and the click to pick with.
    let mut viewport_press: Option<(f64, f64)> = None;
    let mut viewport_click: Option<(f64, f64)> = None;
    // Whether a take goes back to its start at its end (the card's Repeat); kept across takes.
    let mut face_repeat = false;
    // Who speaks each set, read the first time a set opens.
    let mut face_cast: Option<Result<mercs2_engine::facecast::Cast, String>> = None;
    // The clip the face's voice line last asked the player for ([`crate::audioplay::follow`]).
    let mut face_voice: Option<u32> = None;
    let mut voices: Option<crate::voiceidx::Voices> = None;
    let mut voice_rx: Option<std::sync::mpsc::Receiver<Result<crate::voiceidx::Voices, String>>> = None;
    let mut voice_error: Option<String> = None;
    let mut clip_infos: HashMap<u32, Result<ClipInfo, String>> = HashMap::new();
    // The material animation card's playhead, in key-time units.
    let mut manm_t: f32 = 0.0;
    // Which Settings section the centre is showing. The navigator lists them. A chain with no
    // answer opens on its section.
    let mut settings_section = match first {
        Next::Setup(s) => s,
        _ => SettingsSection::Game,
    };
    // Which contribution (if any) the open bench was entered from. The index is what makes a bench
    // edit land back on the RIGHT contribution instead of appending a new one — `Act::Craft` used to
    // carry no index at all, so a bench had no idea what it was editing and no way back.
    let mut craft_subject: Option<usize> = None;
    // The Live page. Its link owns the lua-bridge connection, and the rail cell's dot reads it.
    let mut live_page = crate::live::Page::new(std::env::temp_dir().join("mercs2_workshop_live"));
    let mut live_was_open = false;
    let mut live_acts: Vec<crate::live::Act> = Vec::new();
    // `--ui-state`: applied once the reference data is in; then frames to settle before the capture,
    // and whether the capture has been asked of the scene.
    let mut ui_state = opts.ui_state.clone();
    // Its AUDIO-tab keys, held until the tab's routing is in.
    let mut audio_ui: Option<crate::ui_state::UiState> = None;
    // A `--ui-state` that opened a string table: its capture (path, settle frames), taken once the
    // tables have read.
    let mut text_ui: Option<(PathBuf, u32)> = None;
    // A `--ui-state` that opened a layer: its capture (path, settle frames), taken once its models
    // have loaded.
    let mut level_ui: Option<crate::ui_state::UiState> = None;
    // Whether that state opened a layer.
    let mut level_ui_layer = false;
    // A `--ui-state` that opened a clip: (capture, settle frames, clip, on a hero, frames waited).
    let mut anim_ui: Option<(PathBuf, u32, u32, bool, u32)> = None;
    // A `--ui-state` that runs a Depot item's check chain: (capture, settle frames, item, frames waited).
    let mut chain_ui: Option<(PathBuf, u32, PathBuf, u32)> = None;
    // A `--ui-state` that opens a Missions script: (script, capture, settle frames, frames waited), opened
    // once the page's corpus reference is in.
    let mut script_ui: Option<(String, Option<String>, PathBuf, u32, u32)> = None;
    let mut capture_to: Option<(PathBuf, u32)> = None;
    let mut capture_asked = false;
    // The Audio page (Inspect's AUDIO tab): the captioned inventory, set from the boot thread's
    // `BootData`, and its routing, read from English.wad the first time the tab is shown. Its acts
    // are queued here by keys as well as widgets.
    let mut audio_page = crate::audiopage::Panel::default();
    let mut audio_acts: Vec<crate::audiopage::Act> = Vec::new();
    // The Driving page: one vehicle's driving systems, read from its car template.
    let mut driving_page = crate::drivingpage::Panel::default();
    let mut driving_acts: Vec<crate::drivingpage::Act> = Vec::new();
    // The trailer the Driving page draws on the hitch: its template, model and entity.
    let mut driving_trailer: Option<(u32, u32, Entity)> = None;
    // The exhausts the Driving page plays: the model they are on with what the page asked for, and
    // the started effects.
    let mut driving_exhaust: (u32, Vec<crate::drivingpage::Exhaust>) = (0, Vec::new());
    let mut driving_exhaust_ids: Vec<mercs2_engine::particles::EmitterId> = Vec::new();
    // Whether the preview's palette holds the Driving page's full lock.
    let mut driving_lock_shown = false;
    // The Text tab's string tables: read on a worker the first time a table is opened.
    let mut text_page = crate::textpage::Panel::default();
    let mut text_acts: Vec<crate::textpage::Act> = Vec::new();
    // The UI tab's open movie, the font library and string table every movie reads (read at the
    // first one opened), and its transport's acts.
    let mut movie_view: Option<crate::movieview::MovieView> = None;
    let mut movie_shared: Option<crate::movieview::Shared> = None;
    let mut movie_acts: Vec<crate::movieview::Act> = Vec::new();
    // The Level page's inspector acts, and the window's size in points the viewport is projected to.
    let mut layer_acts: Vec<crate::layerview::LayerAct> = Vec::new();
    let mut layer_screen = egui::vec2(1.0, 1.0);
    // The area the Driving page leaves the viewport, when its bars and bench are up: the model is
    // drawn centred in it.
    let mut driving_vp: Option<egui::Rect> = None;
    // Ctrl (or Cmd) held: the Audio tab's select-all.
    let mut ctrl = false;
    // VO playback, both opened LAZILY on the first ▶ (English.wad + the output device are heavy, and
    // most sessions never touch audio). `vo_stream` is the record index; `vo_player` the device.
    let mut vo_stream: Option<crate::vostream::VoStream> = None;
    let mut vo_player: Option<crate::audioplay::Player> = None;
    // What the status bar says of the clip a FaceFX take gave the player, by clip.
    let mut vo_from: Option<(u32, String)> = None;
    // Remembered so a failed open (missing English.wad / .pws / device) is reported once, not per click.
    let mut vo_error: Option<String> = None;
    // The Depot's own player for its sound previews, opened on the first play, so a preview never
    // interrupts what the face or the Audio page plays.
    let mut depot_player: Option<crate::audioplay::Player> = None;
    // The item and game the Depot's player last played from: leaving the Depot, that item or that
    // game stops it.
    let mut depot_played_from: (Option<std::path::PathBuf>, Vec<String>) = (None, Vec::new());
    // In-flight reference-data download from the Settings button (which replaces the downloaded
    // copy with the pinned release's): the receiver while it runs, plus the latest progress line.
    // The automatic download when no bundle is found runs on the boot thread.
    let mut fetch_rx: Option<std::sync::mpsc::Receiver<crate::fetch::Event>> = None;
    let mut fetch_msg = String::new();
    // The side panels' widths. Only a drag of a panel's edge changes them (`gui::held_side_panel`);
    // a page's content never does, and a page without the panel keeps its width for the return.
    let mut navigator_width = 300.0f32;
    let mut inspector_width = 372.0f32;
    let mut vehicle_inventory: Vec<(&'static str, Vec<(u32, String)>)> = build_donor_inventory(&index, None);
    let mut inventory_dirty = false;
    // After a retarget auto-play, many character clips (weapon/pistol variants) won't bind to the rig;
    // this counts down auto-advances to the NEXT clip until one binds, so the pedestal shows a real
    // (full-body) animation instead of stalling on a non-binding default. 0 = not seeking.
    let mut clip_seek: i32 = 0;
    // ── Skeleton workbench: retarget a Source-rigged import onto a Mercs2 HIER skeleton. ──
    // The detected source rig convention of the current import, the chosen target character skeleton
    // (name + hash), and the computed bone map (source bone → HIER bone + confidence). See retarget.rs.
    let mut retarget: Option<crate::retarget::Retarget> = None;
    let mut retarget_target: Option<(u32, String)> = None;
    // Source .glb path of the current rigged import — re-loaded at faithful-export time so the
    // exported skinning uses the RAW f32 weights + true node graph (not the preview-quantised copy).
    let mut retarget_src_path: Option<std::path::PathBuf> = None;
    // Skeleton navigator: once a target is picked the panel shows the donor/imported bone TREES; this
    // flips back to the character picker to choose a different target.
    let mut show_target_picker = false;
    let mut status = String::from("Enter loads the selected asset. Tab = edit mode. Esc quits.");
    // ── Session log. `status` holds only the LATEST line, so every message before it was lost the
    // moment the next one landed — which is why the rail's "Log" button had nothing to show.
    //
    // History is captured by DIFFING `status` once per frame rather than by routing its forty
    // assignment sites through a helper: the sites are spread across the whole action processor and
    // several are inside closures that already borrow half the world, so the diff catches every
    // transition (including ones a future edit adds) without touching any of them.
    let mut log: std::collections::VecDeque<LogLine> = std::collections::VecDeque::new();
    let mut last_status = String::new();
    let mut log_open = false;
    // Whether the log window is showing Info lines. Warnings and errors are never filterable — a
    // log that can hide its failures is worse than no log.
    let mut log_show_info = true;

    // Orbit camera.
    let mut cam_target = Vec3::ZERO;
    let mut cam_yaw: f32 = 0.6;
    let mut cam_pitch: f32 = -0.35;
    let mut cam_dist: f32 = 8.0;
    // The orbit of the page not shown: the Depot keeps its own, swapped in while the Depot is open.
    let mut parked_cam: (Vec3, f32, f32, f32) = (Vec3::ZERO, 0.6, -0.35, 8.0);
    let mut cam_is_depot = false;
    let mut lmb = false;
    let mut shift = false;
    let mut last_cursor: Option<(f64, f64)> = None;

    let start = std::time::Instant::now();
    let mut last_frame = std::time::Instant::now();

    let refilter = |index: &AssetIndex, kind: Kind, filter: &str, lens: Option<crate::domain::Domain>| -> Vec<usize> {
        let rows = index.rows(kind);
        let mut v = filter_rows(rows, kind, filter, lens, &index.faction_labels);
        v.retain(|&i| index.in_level(&rows[i]));
        v
    };

    let frame =
        move |event: Event<()>, elwt: &ActiveEventLoop| match event {
            Event::AboutToWait => scene.window.request_redraw(),
            Event::WindowEvent { window_id, event } if window_id == scene.window.id() => {
            // Feed the GUI first: when a panel captures the pointer/keyboard, the camera and the
            // app shortcuts stand down (see the `_ if gui_took_it` arm below).
            let gui_took_it = phase != Phase::Booting && gui.on_event(&event);
            match event {
                WindowEvent::CloseRequested => elwt.exit(),
                WindowEvent::Resized(size) => scene.resize(size),
                // Drag-drop IMPORT: .obj / .gltf / .glb dropped on the window goes straight onto
                // the preview pedestal, rendered by the engine like any game asset.
                WindowEvent::DroppedFile(path) => {
                    if phase != Phase::Ready {
                        return;
                    }
                    status = import_file(
                        &path, &mut w, &mut scene, (&mut world, world_scope), &mut imported, &mut preview,
                        &mut cam_target, &mut cam_dist, &mut retarget, &retarget_target,
                        &mut retarget_src_path, &mut wb,
                        &mut sel_bone, donor_ref.map(|(h, _)| h), &index, &anim_sel, &lua_corpus,
                    );
                }
                // GUI captured this input (pointer over a panel / text into a widget): the camera
                // and app shortcuts stand down — but never leave an orbit drag stuck on.
                _ if gui_took_it => {
                    if let WindowEvent::MouseInput {
                        state: ElementState::Released,
                        button: MouseButton::Left,
                        ..
                    } = event
                    {
                        lmb = false;
                    }
                }
                WindowEvent::ModifiersChanged(m) => {
                    shift = m.state().shift_key();
                    ctrl = m.state().control_key() || m.state().super_key();
                }
                WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                    lmb = state == ElementState::Pressed;
                    if lmb {
                        viewport_press = last_cursor;
                    } else if let Some(p) = viewport_press.take() {
                        viewport_click = last_cursor.filter(|c| (c.0 - p.0).hypot(c.1 - p.1) < 4.0);
                    }
                }
                WindowEvent::CursorMoved { position, .. } => {
                    // Absolute-position deltas (no cursor grab): works with normal mice AND
                    // Shadow's absolute-coordinate streaming input (see memory
                    // `shadow-pc-absolute-mouse-input`).
                    if let Some((lx, ly)) = last_cursor {
                        let (dx, dy) = ((position.x - lx) as f32, (position.y - ly) as f32);
                        if lmb && wb == Workbench::Live {
                            let from = live_page.frame.map_or(Vec3::ZERO, |f| f.view.target);
                            live_page.drag(dx, dy, shift, from);
                        } else if lmb && tex_view.is_none() {
                            if shift {
                                // Pan the orbit target in the view plane.
                                let fwd = dir_from(cam_yaw, cam_pitch);
                                let right = Vec3::Y.cross(fwd).normalize();
                                let up = fwd.cross(right).normalize();
                                let k = cam_dist * 0.0016;
                                // Screen-right is world -right here: the renderer mirrors clip X
                                // (see Scene::render's handedness note), so flip the pan to track
                                // the cursor.
                                cam_target += right * (dx * k) - up * (dy * k);
                            } else {
                                cam_yaw += dx * 0.008;
                                cam_pitch = (cam_pitch - dy * 0.008).clamp(-1.5, 1.5);
                            }
                        }
                    }
                    last_cursor = Some((position.x, position.y));
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    let lines = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y,
                        MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                    };
                    if wb == Workbench::Live {
                        live_page.cam.wheel(lines);
                    } else {
                        cam_dist = (cam_dist * 0.9f32.powf(lines)).clamp(0.3, 20000.0);
                    }
                }
                WindowEvent::KeyboardInput {
                    event: KeyEvent { physical_key: PhysicalKey::Code(code), state, text, .. },
                    ..
                } => {
                    if state == ElementState::Released {
                        return;
                    }

                    // Loading screen, and Settings while a chain has no answer: Esc quits; the
                    // browse keys have nothing to browse. (Settings' own widgets take their keys
                    // through egui, above.)
                    if phase != Phase::Ready {
                        if code == KeyCode::Escape {
                            elwt.exit();
                        }
                        return;
                    }

                    // ── Texture plate view: its own small keymap. ──
                    if tex_view.is_some() {
                        match code {
                            KeyCode::Escape | KeyCode::F3 => actions.push(Act::TexClose),
                            KeyCode::BracketRight => actions.push(Act::TexNav(1)),
                            KeyCode::BracketLeft => actions.push(Act::TexNav(-1)),
                            _ => {}
                        }
                        return;
                    }

                    // ── The Level page shows none of Inspect's list, so no key drives it. Esc still quits. ──
                    if wb == Workbench::Level {
                        match code {
                            KeyCode::Escape => elwt.exit(),
                            KeyCode::KeyQ => level_tool = crate::layerview::Tool::Select,
                            KeyCode::KeyW => level_tool = crate::layerview::Tool::Move,
                            KeyCode::KeyE => level_tool = crate::layerview::Tool::Turn,
                            _ => {}
                        }
                        return;
                    }

                    // ── The Audio tab: its own keys; nothing types into the asset filter, which the
                    // tab does not show. Esc still quits and ←/→ still step the tabs. ──
                    if wb == Workbench::Inspect && kind == Kind::Audio {
                        if let Some(a) = crate::audiopage::shortcut(code, ctrl) {
                            audio_acts.push(a);
                            return;
                        }
                        if !matches!(code, KeyCode::Escape | KeyCode::ArrowLeft | KeyCode::ArrowRight) {
                            return;
                        }
                    }
                    match code {
                        KeyCode::Escape => elwt.exit(),
                        // ── Browser: navigation + filter typing. ──
                        KeyCode::ArrowUp => sel = sel.saturating_sub(1),
                        KeyCode::ArrowDown => {
                            sel = (sel + 1).min(filtered.len().saturating_sub(1));
                        }
                        KeyCode::PageUp => sel = sel.saturating_sub(24),
                        KeyCode::PageDown => {
                            sel = (sel + 24).min(filtered.len().saturating_sub(1));
                        }
                        KeyCode::Home => sel = 0,
                        KeyCode::End => sel = filtered.len().saturating_sub(1),
                        KeyCode::ArrowLeft | KeyCode::ArrowRight => {
                            // Cycles the whole category strip now that there are eight of them,
                            // not two. Left steps back, right steps forward, both wrapping.
                            let cur = Kind::TABS.iter().position(|k| *k == kind).unwrap_or(0);
                            let n = Kind::TABS.len();
                            let step = if code == KeyCode::ArrowLeft { n - 1 } else { 1 };
                            kind = Kind::TABS[(cur + step) % n];
                            filtered = refilter(&index, kind, &filter, lens);
                            sel = 0;
                        }
                        KeyCode::Backspace => {
                            filter.pop();
                            filtered = refilter(&index, kind, &filter, lens);
                            sel = sel.min(filtered.len().saturating_sub(1));
                        }
                        KeyCode::Enter => actions.push(Act::LoadRow(sel)),
                        // ── Preview actions (also reachable from the inspector GUI). ──
                        _ if shortcut_act(code).is_some() => actions.extend(shortcut_act(code)),
                        KeyCode::F10 => {
                            if let Some(p) = &preview {
                                actions.push(Act::OpenExport(p.hash, p.label.clone()));
                            }
                        }
                        KeyCode::BracketLeft | KeyCode::BracketRight => {
                            if let Some(p) = &mut preview {
                                if !p.draws.is_empty() {
                                    let n = p.draws.len();
                                    p.sel_group = if code == KeyCode::BracketRight {
                                        (p.sel_group + 1) % n
                                    } else {
                                        (p.sel_group + n - 1) % n
                                    };
                                }
                            }
                        }
                        _ => {
                            // Remaining printable keys type into the filter.
                            if let Some(t) = text {
                                let mut changed = false;
                                for c in t.chars() {
                                    // ',' '.' '\\' are anim keys, NOT filter chars.
                                    if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                                        filter.push(c.to_ascii_lowercase());
                                        changed = true;
                                    }
                                }
                                if changed {
                                    filtered = refilter(&index, kind, &filter, lens);
                                    sel = 0;
                                }
                            }
                        }
                    }
                }
                WindowEvent::RedrawRequested => {
                    let t = start.elapsed().as_secs_f32();
                    let dt = last_frame.elapsed().as_secs_f32().min(0.05);
                    last_frame = std::time::Instant::now();
                    // Entering or leaving the Depot swaps in the other page's orbit.
                    if (wb == Workbench::Depot) != cam_is_depot {
                        let shown = (cam_target, cam_yaw, cam_pitch, cam_dist);
                        (cam_target, cam_yaw, cam_pitch, cam_dist) = parked_cam;
                        parked_cam = shown;
                        cam_is_depot = wb == Workbench::Depot;
                    }

                    // ── Reference-data download (Settings): drain whatever the worker has said. A
                    // finished download re-resolves the chain, which loads it in place when it is
                    // now the source in use. ──
                    if let Some(rx) = &fetch_rx {
                        let mut finished = false;
                        loop {
                            match rx.try_recv() {
                                Ok(crate::fetch::Event::Progress(m)) => fetch_msg = m,
                                Ok(crate::fetch::Event::Done(p)) => {
                                    cfg_note = Some(Ok(format!("Reference data installed to {}.", p.display())));
                                    // Re-downloaded into the folder in use: same path, new files, so
                                    // the chain alone would see nothing to reload.
                                    if loaded_data.as_deref() == Some(p.as_path()) {
                                        loaded_data = None;
                                    }
                                    chains_dirty = true;
                                    finished = true;
                                }
                                Ok(crate::fetch::Event::Failed(e)) => {
                                    cfg_note = Some(Err(format!("Download failed: {e}")));
                                    finished = true;
                                }
                                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                                // Worker vanished without a verdict — do not leave the UI spinning.
                                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                    finished = true;
                                    break;
                                }
                            }
                        }
                        if finished {
                            fetch_rx = None;
                            fetch_msg.clear();
                        }
                    }

                    // ── A source changed in Settings: re-resolve both chains and do what they ask —
                    // nothing, unload into Settings, or reload in place. Anything tied to what is
                    // being replaced is dropped first, so no page keeps state from the old archive
                    // or bundle. ──
                    if (chains_dirty || level_dirty) && phase != Phase::Booting {
                        chains_dirty = false;
                        game_chain = crate::chains::game(opts.wad_flag.as_deref());
                        data_chain = crate::chains::data();
                        let loaded_wad = (!wadpath.is_empty()).then(|| PathBuf::from(&wadpath));
                        let mut next = next_step(loaded_wad.as_deref(), loaded_data.as_deref(), &game_chain, &data_chain);
                        // A level is a different stack over the same base, so it reloads as a new
                        // archive does.
                        if std::mem::take(&mut level_dirty) && next == Next::Stay {
                            next = Next::Boot { archive: loaded_wad.clone(), data: true };
                        }
                        if reload_capture.is_some() && !matches!(next, Next::Boot { .. }) {
                            eprintln!("--ui-state: run_wad / run_data started no reload ({next:?}): it names what is already loaded, or leaves a chain with no answer");
                            std::process::exit(2);
                        }
                        let (drop_archive, drop_data) = match &next {
                            Next::Stay => (false, false),
                            Next::Setup(SettingsSection::Game) => (true, true),
                            Next::Setup(_) => (false, true),
                            Next::Boot { archive, .. } => (archive.is_some(), true),
                        };
                        if drop_archive {
                            // The scene keeps uploads by model hash, and the donor path skips a hash
                            // it already has: a hash both archives share would draw the old mesh.
                            if let Some(p) = preview.take() {
                                scene.forget_entity(p.scope, p.entity);
                                scene.unload_model(p.scope, p.hash);
                            }
                            if let Some((h, e)) = donor_ref.take() {
                                scene.forget_entity(world_scope, e);
                                scene.unload_model(world_scope, h);
                            }
                            if let Some((_, h, e)) = driving_trailer.take() {
                                scene.forget_entity(world_scope, e);
                                scene.unload_model(world_scope, h);
                            }
                            for id in driving_exhaust_ids.drain(..) {
                                scene.fx_remove_effect(id);
                            }
                            driving_exhaust = (0, Vec::new());
                            driving_lock_shown = false;
                            driving_page.reset();
                            world = World::new();
                            hero_renderers.clear();
                            tex_view = None;
                            export_dialog = None;
                            craft_subject = None;
                            retarget_target = None;
                            mod_donor = None;
                            vo_stream = None;
                            vo_player = None;
                            vo_error = None;
                            face = None;
                            face_cast = None;
                            voices = None;
                            voice_error = None;
                            if let Some(v) = layer_view.take() {
                                v.teardown(&mut scene, (&mut world, world_scope), &[]);
                            }
                            level_page.forget();
                            // The Depot's world holds models of the old archive too.
                            depot_preview = None;
                            depot_layer = None;
                            depot_terrain = None;
                            depot_terrain_failed = None;
                            depot_tiny = None;
                            depot_tiny_failed = None;
                            depot_vfx = None;
                            depot_vfx_atlas = None;
                            depot_vfx_failed = None;
                            scene.forget_scope(depot_scope);
                            depot_layer_failed = None;
                            depot_world = World::new();
                            // And the texture preview's still render.
                            scene.forget_scope(shot_scope);
                            shot_world = World::new();
                            shot_drawn = None;
                            shot_waiting = None;
                            layer_templates = None;
                            if let Some(v) = vfx_view.take() {
                                v.close(&mut scene);
                            }
                            vfx_atlas = None;
                            vfx_atlas_tex = None;
                            vfx_rects.clear();
                            if let Some(v) = movie_view.take() {
                                v.close(&mut gui);
                            }
                            movie_shared = None;
                            w = WadStack::empty();
                            index = AssetIndex::build(&[], &[], HashMap::new());
                            anim_sel = None;
                            // Skeletons and clips are the archive's; the hero is checked against the
                            // new catalog when it lands.
                            skeletons = None;
                            skel_rx = None;
                            skel_error = None;
                            hero_picker = None;
                            anim_clip = None;
                            clip_infos.clear();
                            clip_loader = ClipLoader::spawn(String::new(), Vec::new());
                            shell_plate = None;
                            wadpath.clear();
                            overlays.clear();
                            qm_stack.clear();
                            mod_out.clear();
                            filtered = refilter(&index, kind, &filter, lens);
                            sel = 0;
                            inventory_dirty = true;
                        }
                        if drop_data {
                            lua_corpus.clear();
                            lua_view = None;
                            missions_panel = crate::missions::Panel::default();
                            // Its routing reads English.wad beside the archive, its clips the bundle.
                            audio_page = crate::audiopage::Panel::default();
                            // Its tables are the archive's, its key names the bundle's.
                            text_page = crate::textpage::Panel::default();
                            loaded_data = None;
                        }
                        match next {
                            Next::Stay => {}
                            Next::Setup(s) => {
                                phase = Phase::Setup;
                                wb = Workbench::Settings;
                                settings_section = s;
                            }
                            Next::Boot { archive, data } => {
                                boot_fail = None;
                                boot_target = 0.02;
                                boot_shown = 0.0;
                                boot_stage = if archive.is_some() { "asset catalog" } else { "reference data" };
                                boot_rx = Some(spawn_boot(
                                    archive.as_deref().map(|p| stack_of(p, opts.auto_patch, &opts.extra_overlays)),
                                    level_want.clone(),
                                    data,
                                ));
                                phase = Phase::Booting;
                            }
                        }
                    }

                    // ── Loading screen: engine loading path (shell plate + spinner + bar) while a
                    // boot runs, then into the app. A boot that fails lands on Settings with the
                    // failing chain in red and the error under it. ──
                    if phase == Phase::Booting {
                        let mut ended: Option<Result<(), (Which, String)>> = None;
                        if let Some(rx) = &boot_rx {
                            loop {
                                match rx.try_recv() {
                                    Ok(Boot::Prog(f, stage)) => {
                                        boot_target = f;
                                        boot_stage = stage;
                                    }
                                    Ok(Boot::Archive(a)) => {
                                        let Archive { wadpath: p, overlays: o, w: nw, index: ni, anim_sel: asel, shell_plate: sp, boot_skull, pixel_samplers: ps, levels: found, level: open } = *a;
                                        levels = found;
                                        level = open;
                                        scene.set_pixel_samplers(ps.clone());
                                        pixel_samplers = Some(ps);
                                        clip_loader = ClipLoader::spawn(p.clone(), o.clone());
                                        mod_out = mod_out_beside(&p);
                                        qm_stack = std::iter::once(p.clone()).chain(o.iter().cloned()).collect();
                                        wadpath = p;
                                        overlays = o;
                                        w = nw;
                                        index = ni;
                                        anim_sel = asel;
                                        shell_plate = sp;
                                        // BOOT art: the authentic Loading.wad gold skull — the
                                        // boot-mode loading shader draws it pulsing on black with
                                        // the warm sheen. The shell plate takes over as the browse
                                        // backdrop once the boot completes.
                                        if let Some(td) = boot_skull.as_ref().or(shell_plate.as_ref()) {
                                            scene.set_loading_art(td);
                                        }
                                        filtered = refilter(&index, kind, &filter, lens);
                                        sel = 0;
                                        inventory_dirty = true;
                                    }
                                    Ok(Boot::Done(data)) => {
                                        if let Some(data) = data {
                                            let BootData { home, names, lua, missions, audio_idx: audio, cjk_font, namer, secs } = *data;
                                            theme::add_cjk_font(&gui.ctx, cjk_font);
                                            index.apply_names(names);
                                            state_namer = namer;
                                            lua_corpus = lua;
                                            // The Missions blueprint editor's script list and palette
                                            // come from the corpus the boot thread indexed.
                                            missions_panel.set_reference(missions, &lua_corpus);
                                            audio_page.set_index(audio);
                                            audio_page.set_level(level.as_ref().map(|l| l.wad.clone()), index.names.clone());
                                            loaded_data = Some(home);
                                            qm_corpus = crate::quartermaster::corpus_root();
                                            status = format!(
                                                "{} names loaded ({secs:.1}s) — {} models, {} textures, {} lua scripts",
                                                index.names.len(),
                                                index.models().len(),
                                                index.textures().len(),
                                                lua_corpus.len()
                                            );
                                        }
                                        filtered = refilter(&index, kind, &filter, lens);
                                        inventory_dirty = true; // names now resolve → build the vehicle inventory
                                        sel = sel.min(filtered.len().saturating_sub(1));
                                        // A saved hero this archive does not hold is cleared, and said.
                                        if let Some(h) = &hero {
                                            if !index.models().iter().any(|r| r.hash == h.hash && r.label() == h.label) {
                                                status = format!("the hero {} is not in this archive — pick another on the Anims tab", h.label);
                                                hero = None;
                                                cfg.hero = None;
                                                if let Err(e) = cfg.save() {
                                                    status = format!("{status} (settings not saved: {e})");
                                                }
                                            }
                                        }
                                        // Swap the boot skull out for the shell plate (browse backdrop).
                                        if let Some(td) = &shell_plate {
                                            scene.set_loading_art(td);
                                        }
                                        ended = Some(Ok(()));
                                        // The loader's last word: it exits after sending this, so the
                                        // next receive would see it gone and call that a failure.
                                        break;
                                    }
                                    Ok(Boot::Failed(which, e)) => {
                                        ended = Some(Err((which, e)));
                                        break;
                                    }
                                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                        let which = if wadpath.is_empty() { Which::Game } else { Which::Data };
                                        ended = Some(Err((which, "the loader stopped without a result".to_string())));
                                        break;
                                    }
                                }
                            }
                        }
                        match ended {
                            None => {}
                            Some(Ok(())) => {
                                boot_rx = None;
                                // The chains as they stand now: a boot that downloaded the bundle
                                // made the downloaded copy the data chain's answer.
                                game_chain = crate::chains::game(opts.wad_flag.as_deref());
                                data_chain = crate::chains::data();
                                phase = Phase::Ready;
                                if !ever_ready {
                                    wb = resume_wb;
                                }
                                ever_ready = true;
                                boots_done += 1;
                            }
                            Some(Err((which, e))) => {
                                eprintln!("workshop: {e}");
                                if ui_state.is_some() || reload_capture.is_some() {
                                    eprintln!("--ui-state: the window never left the loading screen: {e}");
                                    std::process::exit(2);
                                }
                                boot_rx = None;
                                // What the failed boot half-loaded goes with it.
                                if which == Which::Game {
                                    w = WadStack::empty();
                                    index = AssetIndex::build(&[], &[], HashMap::new());
                                    wadpath.clear();
                                    overlays.clear();
                                    qm_stack.clear();
                                    filtered = refilter(&index, kind, &filter, lens);
                                    sel = 0;
                                }
                                let chain = if which == Which::Game { &mut game_chain } else { &mut data_chain };
                                chain.fail_in_use(if which == Which::Game { "WON'T OPEN" } else { "UNREADABLE" }, e.clone());
                                boot_fail = Some((which, e.clone()));
                                cfg_note = Some(Err(e));
                                phase = Phase::Setup;
                                wb = Workbench::Settings;
                                settings_section = if which == Which::Game { SettingsSection::Game } else { SettingsSection::Data };
                            }
                        }
                        if phase == Phase::Booting {
                            boot_shown += (boot_target - boot_shown) * (1.0 - (-3.0 * dt).exp());
                            let (wpx, hpx) = (scene.size.width as f32, scene.size.height as f32);
                            // Retail layout: green tip line centred at ~2/3 height; bold orange
                            // "Loading" at the lower right (gently breathing like the game's).
                            const TIP_GREEN: [f32; 4] = [0.76, 0.80, 0.44, 1.0];
                            const LOAD_ORANGE: [f32; 4] = [1.0, 0.62, 0.12, 1.0];
                            let stage = format!("loading {boot_stage}");
                            let sw = stage.len() as f32 * 8.0 * UI_S;
                            text_sh(&mut scene, (wpx - sw) * 0.5, hpx * 0.66, UI_S, TIP_GREEN, &stage);
                            let ls = UI_S * 1.5; // 24px
                            let mut oc = LOAD_ORANGE;
                            oc[3] = 0.75 + 0.25 * (t * 2.0).sin();
                            let lw = "Loading".len() as f32 * 8.0 * ls;
                            text_sh(&mut scene, wpx - lw - 56.0, hpx * 0.84, ls, oc, "Loading");
                            match scene.render_boot(t, boot_shown.min(0.98)) {
                                Ok(())
                                | Err(SurfaceError::Lost | SurfaceError::Outdated | SurfaceError::Occluded) => {}
                                Err(e) => eprintln!("surface error: {e:?}"),
                            }
                            return;
                        }
                    }

                    // ── Background clip loads: drain finished decodes into the current
                    // preview's cache (stale previews' results are dropped). ──
                    while let Ok(done) = clip_loader.rx.try_recv() {
                        clip_loader.inflight.remove(&(done.preview, done.hash));
                        if let Some(p) = &mut preview {
                            if p.hash == done.preview {
                                let bound = done.clip.is_some();
                                // A "good" auto-play clip is a NORMAL full-body one: it binds and has a
                                // sane transform-track count. The ~105-track clip is the engine's SPECIAL
                                // reference pose (game_world excludes it) and contorts the skeleton; very
                                // low counts are partial/weapon poses. Auto-seek skips both.
                                let tracks = done.clip.as_ref().map(|c| c.num_transform_tracks).unwrap_or(0);
                                let good = bound && (20..=90).contains(&tracks);
                                let is_cur = p.cur_clip.map(|ci| p.clip_catalog[ci].hash) == Some(done.hash);
                                p.clip_cache.insert(done.hash, done.clip);
                                if good && is_cur {
                                    clip_seek = 0; // found a real full-body clip — stop seeking
                                } else if !good && is_cur && clip_seek > 0 && !p.clip_catalog.is_empty() {
                                    // Auto-advance past non-binding / special / partial clips.
                                    clip_seek -= 1;
                                    let n = p.clip_catalog.len();
                                    let next = (p.cur_clip.unwrap_or(0) + 1) % n;
                                    p.cur_clip = Some(next);
                                    p.anim_time = 0.0;
                                    let h = p.clip_catalog[next].hash;
                                    clip_loader.request(p.hash, &p.hier, h);
                                } else if !bound && is_cur {
                                    let label = p
                                        .clip_catalog
                                        .iter()
                                        .find(|e| e.hash == done.hash)
                                        .map(|e| e.label.clone())
                                        .unwrap_or_else(|| format!("0x{:08X}", done.hash));
                                    status = unplayable(&clip_infos, done.hash, &label, &p.hier);
                                }
                            }
                        }
                    }

                    // ── Background publish: collect the report, print the per-asset self-test,
                    // and load the written wad as an overlay so the new hashes appear in the
                    // browser immediately (the publish self-test loop). ──
                    let mut publish_msg = None;
                    if let Some(p) = &publisher {
                        match p.rx.try_recv() {
                            Ok(m) => publish_msg = Some(m),
                            Err(std::sync::mpsc::TryRecvError::Empty) => {}
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                publish_msg = Some(Err("publish worker died".into()))
                            }
                        }
                    }
                    if let Some(msg) = publish_msg {
                        publisher = None;
                        match msg {
                            Ok(report) => {
                                let ok = report.results.iter().filter(|(_, r)| r.is_ok()).count();
                                for (name, r) in &report.results {
                                    match r {
                                        Ok(s) => eprintln!("[publish] self-test {name}: {s}"),
                                        Err(e) => eprintln!("[publish] self-test {name}: FAIL {e}"),
                                    }
                                }
                                status = format!(
                                    "published {} ({} bytes, sha256 {}…) — self-test {}/{} OK",
                                    report.path.display(),
                                    report.bytes,
                                    &report.sha256[..16],
                                    ok,
                                    report.results.len()
                                );
                                let path_str = report.path.to_string_lossy().into_owned();
                                match wad::open(&path_str) {
                                    Ok(nw) => {
                                        w.wads.push(nw);
                                        w.labels.push(path_str);
                                        let names = std::mem::take(&mut index.names);
                                        index = AssetIndex::build(&w.wads, &w.side, names);
                                        index.level_src = level_source(&w, &level);
                                        // The new overlay may carry its own worldentity.
                                        let kit_templates = match load_kit_templates(&mut w) {
                                            Ok(t) => t,
                                            Err(e) => {
                                                status.push_str(&format!(" (kit templates unreadable, no template rows: {e})"));
                                                KitTemplates::default()
                                            }
                                        };
                                        index.add_kit_templates(&kit_templates);
                                        filtered = refilter(&index, kind, &filter, lens);
                                        inventory_dirty = true;
                                        sel = sel.min(filtered.len().saturating_sub(1));
                                    }
                                    Err(e) => {
                                        status.push_str(&format!(" (overlay reload failed: {e})"))
                                    }
                                }
                            }
                            Err(e) => status = format!("PUBLISH FAILED: {e}"),
                        }
                    }

                    // ── Background F10 export: collect the finished bundle path (or error) and
                    // clear the in-flight handle so the progress window closes. ──
                    let mut export_msg = None;
                    if let Some(e) = &exporter {
                        match e.rx.try_recv() {
                            Ok(m) => export_msg = Some(m),
                            Err(std::sync::mpsc::TryRecvError::Empty) => {}
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                export_msg = Some(Err("export worker died".into()))
                            }
                        }
                    }
                    if let Some(msg) = export_msg {
                        let lbl = exporter.take().map(|e| e.label).unwrap_or_default();
                        status = match msg {
                            Ok(dir) => format!("exported {lbl} -> {dir}"),
                            Err(e) => format!("EXPORT FAILED: {e}"),
                        };
                    }

                    // ── Conform live preview: drive the imported pedestal entity from the conform
                    // panel's scale/pos/rot so its placement against the donor reference is visible
                    // in the viewport (the same transform is baked into the export). ──
                    if conform_live {
                        if let Some(p) = &preview {
                            if imported.contains_key(&p.hash) {
                                let _ = world.insert_one(
                                    p.entity,
                                    Transform {
                                        translation: Vec3::from(conform_t),
                                        rotation: conform_quat(conform_r),
                                        scale: Vec3::splat(conform_scale),
                                    },
                                );
                            }
                        }
                    }

                    // ── Animation: sample the preview's active clip into its palette (paused =
                    // resample the held time, so scrubbing/pausing still shows the exact pose). ──
                    // FaceFX on the shown model writes its face bones over the clip's (or over
                    // the bind pose with no clip); its anim time runs with the clip's play
                    // state and starts over past the anim's end.
                    let mut face_bones: Vec<(usize, mercs2_formats::anim::QsTransform)> = Vec::new();
                    if let Some(p) = &mut preview {
                        if let Some(f) = face.as_mut().filter(|f| f.model == p.hash) {
                            // First frame on its model: frame the face, and a set starts playing
                            // (the model it opened may have just loaded, paused).
                            if !f.framed {
                                f.framed = true;
                                if let Some((c, d, yaw)) = f.framing(&p.rig) {
                                    cam_target = c;
                                    cam_dist = d;
                                    cam_yaw = yaw;
                                    cam_pitch = 0.0;
                                }
                                if f.anim.is_some() {
                                    p.playing = f.play_on_open;
                                }
                            }
                            if let Some(rx) = &voice_rx {
                                match rx.try_recv() {
                                    Ok(Ok(v)) => {
                                        voices = Some(v);
                                        voice_rx = None;
                                    }
                                    Ok(Err(e)) => {
                                        voice_error = Some(e);
                                        voice_rx = None;
                                    }
                                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                        voice_error = Some("the voice index reader stopped".into());
                                        voice_rx = None;
                                    }
                                }
                            }
                            if f.set.is_some() && voices.is_none() && voice_rx.is_none() && voice_error.is_none() {
                                voice_rx = Some(crate::voiceidx::spawn(w.labels.clone(), w.side_labels.clone()));
                            }
                            // The take's voice line (the wavebank clip its name hashes to); until the
                            // clip index is read the face holds at the start. A line that cannot play
                            // says why and the face plays on silent.
                            if f.voice_due && p.playing {
                                let take = match (&f.set, f.anim) {
                                    (Some((_, s)), Some(i)) => Some(s.group.anims[i].name.clone()),
                                    _ => None,
                                };
                                match (take, &voices, &voice_error) {
                                    (None, _, _) => f.voice_due = false,
                                    (Some(take), _, Some(e)) => {
                                        f.voice_due = false;
                                        status = format!("{take}: no voice — {e}");
                                    }
                                    (Some(take), Some(vs), None) => {
                                        f.voice_due = false;
                                        let clip = mercs2_formats::hash::pandemic_hash_m2(&take);
                                        let pcm = match vs.by_clip.get(&clip) {
                                            None => Err(format!("no wavebank holds clip 0x{clip:08X}")),
                                            Some(crate::voiceidx::Voice::Embedded { path, bank }) => {
                                                let from = format!("wavebank 0x{bank:08X}");
                                                crate::voiceidx::pcm(path, *bank, clip).map(|(s, r, c)| (s, r, c, from))
                                            }
                                            Some(crate::voiceidx::Voice::OtherStream { bank }) => {
                                                Err(format!("clip 0x{clip:08X} streams from bank 0x{bank:08X}, whose .pws is not read"))
                                            }
                                            Some(crate::voiceidx::Voice::Stream { wave }) => {
                                                if vo_stream.is_none() {
                                                    let data_dir = std::path::Path::new(&wadpath).parent().map(|p| p.to_path_buf()).unwrap_or_default();
                                                    vo_stream = crate::vostream::VoStream::open(&data_dir).map_err(|e| vo_error = Some(e)).ok();
                                                }
                                                match &vo_stream {
                                                    Some(vo) => vo.clip_pcm(*wave).map(|c| (c.samples, c.rate, c.channels, "vo_stream.english.pws".to_string())),
                                                    None => Err(vo_error.clone().unwrap_or_default()),
                                                }
                                            }
                                        };
                                        if vo_player.is_none() {
                                            vo_player = crate::audioplay::Player::start();
                                        }
                                        match (pcm, &vo_player) {
                                            (Ok((samples, rate, channels, from)), Some(_)) => {
                                                f.line = Some(VoiceLine { clip, samples, rate, channels, from: format!("{take} from {from}") });
                                            }
                                            (Ok(_), None) => status = format!("{take}: no voice — no audio output device"),
                                            (Err(e), _) => status = format!("{take}: no voice — {e}"),
                                        }
                                    }
                                    (Some(_), None, None) => {}
                                }
                            }
                            if p.playing && !f.voice_due && !f.stopped && f.anim.is_some() {
                                match take_step(f.time, dt, f.length(), face_repeat) {
                                    Some(t) => f.time = t,
                                    // The device runs a lead behind this clock: the take waits at its
                                    // end for its line to finish.
                                    None if f.line.as_ref().is_some_and(|l| {
                                        vo_player.as_ref().and_then(|v| v.status()).is_some_and(|s| s.clip == l.clip)
                                    }) =>
                                    {
                                        f.time = f.length();
                                    }
                                    None => {
                                        f.time = 0.0;
                                        f.stopped = true;
                                        p.playing = p.cur_clip.is_some();
                                    }
                                }
                            }
                            let solved = if p.retarget_source.is_some() {
                                Err("a retargeted import's skeleton is not the one its actor was authored for".to_string())
                            } else {
                                f.locals(&p.rig)
                            };
                            match solved {
                                Ok(b) => face_bones = b,
                                Err(e) => {
                                    status = format!("FaceFX on {} stopped: {e}", f.actor);
                                    face = None;
                                }
                            }
                        }
                    }
                    // The voice line follows the take, whatever moved it: a pause, a scrub, another
                    // take, or the set going away.
                    let shown = preview.as_ref().map(|p| (p.hash, p.playing));
                    let line = face.as_ref().filter(|f| !f.stopped).and_then(|f| {
                        let (_, playing) = shown.filter(|(hash, _)| *hash == f.model)?;
                        let l = f.line.as_ref()?;
                        Some((crate::audioplay::Want { clip: l.clip, playing, at_s: f.time, length_s: l.length_s() }, l))
                    });
                    if let Some(player) = &vo_player {
                        let want = line.as_ref().map(|(w, _)| *w);
                        for cmd in crate::audioplay::follow(want.as_ref(), face_voice, player.status()) {
                            match cmd {
                                crate::audioplay::Cmd::Start { at_s, paused } => {
                                    if let Some((_, l)) = &line {
                                        player.play_from(l.clip, l.samples.clone(), l.rate, l.channels, at_s, paused);
                                        vo_from = Some((l.clip, l.from.clone()));
                                    }
                                }
                                crate::audioplay::Cmd::Pause => player.pause(),
                                crate::audioplay::Cmd::Resume => player.resume(),
                                crate::audioplay::Cmd::Seek(at_s) => player.seek(at_s),
                                crate::audioplay::Cmd::Stop => player.stop(),
                            }
                        }
                        face_voice = want.map(|w| w.clip);
                    }
                    if let Some(p) = &mut preview {
                        if p.cur_clip.is_none() && !face_bones.is_empty() {
                            let mats = pose::havok_palette_in_place_replacing(&p.rig, &[], &[], 0, &face_bones);
                            let _ = world.insert_one(p.entity, SkinPalette { mats });
                        }
                        if let Some(ci) = p.cur_clip {
                            let hash = p.clip_catalog[ci].hash;
                            if let Some(Some(ca)) = p.clip_cache.get(&hash) {
                                if p.playing {
                                    (p.anim_time, _) = advance_clip(p.anim_time, dt, ca.clip.duration, true);
                                }
                                let mats = clip_palette(p, ca, p.anim_time, &face_bones);
                                let _ = world.insert_one(p.entity, SkinPalette { mats });
                            }
                        }
                    }

                    // ── Rotors: step the helicopter's rotor speed (the preview stands on the ground, so
                    // its contact listener is never empty), run each `PgRotorBoneController`, re-gate when
                    // a rotor's blades/blur change, and turn each hub over this frame's palette. ──
                    if let Some(p) = &mut preview {
                        if !p.rotors.is_empty() {
                            let shown = |p: &Preview| -> Vec<_> {
                                let s = p.rotor_speed();
                                p.rotors.iter().map(|(c, _)| c.shows(s, false)).collect()
                            };
                            let before = shown(p);
                            let input = p.rotor_input;
                            if let Some(h) = &mut p.heli {
                                h.step(dt, input, 1, false);
                            }
                            let speed = p.rotor_speed();
                            for (c, _) in &mut p.rotors {
                                c.update(speed, dt, false);
                            }
                            if shown(p) != before {
                                p.regate(&mut scene).unwrap_or_else(|e| panic!("{}: {e}", p.label));
                            }
                            // The animation block above wrote a fresh palette this frame only when a
                            // decoded clip is current; otherwise the rotors turn the rest palette.
                            let sampled = p.cur_clip.is_some_and(|ci| {
                                matches!(p.clip_cache.get(&p.clip_catalog[ci].hash), Some(Some(_)))
                            });
                            let mut mats = match sampled {
                                true => world
                                    .get::<&SkinPalette>(p.entity)
                                    .map(|s| s.mats.clone())
                                    .unwrap_or_else(|e| panic!("{}: no palette: {e}", p.label)),
                                false => p.bind.clone(),
                            };
                            for (c, subtree) in &p.rotors {
                                mercs2_engine::vehicle::rotor::spin_subtree(&mut mats, &p.rig[subtree[0]].world_bind, subtree, c.angle)
                                    .unwrap_or_else(|e| panic!("{}: {e}", p.label));
                            }
                            let _ = world.insert_one(p.entity, SkinPalette { mats });
                        }
                    }

                    // ── Driving's Show full lock: the steered wheels' nodes turned over this frame's
                    // palette. The rest palette comes back on the frame the lock goes off. ──
                    let steer_pose = match wb == Workbench::Domain(crate::domain::Domain::Driving) {
                        true => driving_page.steer_pose(),
                        false => Vec::new(),
                    };
                    if let Some(p) = preview.as_ref().filter(|_| !steer_pose.is_empty() || driving_lock_shown) {
                        // Whether a block above wrote this frame's palette: a face, a clip, the rotors.
                        let written = !p.rotors.is_empty()
                            || (p.cur_clip.is_none() && !face_bones.is_empty())
                            || p.cur_clip.is_some_and(|ci| matches!(p.clip_cache.get(&p.clip_catalog[ci].hash), Some(Some(_))));
                        let mut mats = match written {
                            true => world
                                .get::<&SkinPalette>(p.entity)
                                .map(|s| s.mats.clone())
                                .unwrap_or_else(|e| panic!("{}: no palette: {e}", p.label)),
                            false => p.bind.clone(),
                        };
                        let binds: Vec<[[f32; 4]; 4]> = p.rig.iter().map(|b| b.world_bind).collect();
                        match crate::drivingpage::turn_nodes(&mut mats, &p.hier_nodes, &binds, &steer_pose) {
                            Ok(()) => {
                                let _ = world.insert_one(p.entity, SkinPalette { mats });
                            }
                            Err(e) => driving_page.lock_problem = Some(e),
                        }
                        driving_lock_shown = !steer_pose.is_empty();
                    }

                    // ── The inspector GUI: toolbar, browser, Details panel, texture window.
                    // Widgets queue `Act`s; the processor below executes them. ──
    let mut qm_acts: Vec<crate::quartermaster::Act> = Vec::new();
                    // ── `--ui-state`: put the window in the named state, once the reference data is
                    // in (names resolve), and start the countdown to the capture. ──
                    if let Some(st) = ui_state.take() {
                        // The state opens a string table, which reads on a worker before the capture.
                        let mut waits_on_text = false;
                        // The state opens a clip: (its hash, whether a hero plays it) — the capture waits
                        // for the clip's load on the hero, or for the picker's skeletons.
                        let mut waits_on_clip: Option<(u32, bool)> = None;
                        let applied = (|| -> Result<(), String> {
                            use crate::ui_state::pick;
                            let model = |name: &str| -> Result<(u32, String), String> {
                                index
                                    .models()
                                    .iter()
                                    .find(|r| r.label() == name)
                                    .map(|r| (r.hash, r.label()))
                                    .ok_or_else(|| format!("no model named {name:?} in the catalog"))
                            };
                            if let Some(p) = &st.page {
                                let mut pages: Vec<(&str, Workbench)> =
                                    Workbench::ALL.iter().map(|w| (w.label(), *w)).collect();
                                pages.push((Workbench::Live.label(), Workbench::Live));
                                wb = pick("page", p, &pages)?;
                            }
                            if let Some(r) = &st.live_replay {
                                live_page.link.replay(r.clone());
                            }
                            if let Some([yaw, pitch, zoom]) = st.live_camera {
                                live_page.cam.yaw = yaw;
                                live_page.cam.pitch = pitch;
                                live_page.cam.zoom = zoom;
                            }
                            if let Some([yaw, pitch]) = st.orbit {
                                cam_yaw = yaw;
                                cam_pitch = pitch.clamp(-1.5, 1.5);
                            }
                            if let Some(s) = &st.settings_section {
                                let sections: Vec<(&str, SettingsSection)> =
                                    SettingsSection::ALL.iter().map(|s| (s.label(), *s)).collect();
                                settings_section = pick("settings section", s, &sections)?;
                            }
                            if let Some(t) = &st.tab {
                                let tabs: Vec<(&str, Kind)> = Kind::TABS.iter().map(|k| (k.label(), *k)).collect();
                                kind = pick("tab", t, &tabs)?;
                            }
                            if let Some(l) = &st.lens {
                                let mut lenses: Vec<(&str, Option<crate::domain::Domain>)> = vec![("All", None)];
                                lenses.extend(Workbench::lenses().into_iter().map(|d| (d.label(), Some(d))));
                                lens = pick("lens", l, &lenses)?;
                            }
                            if let Some(f) = &st.filter {
                                filter = f.clone();
                            }
                            filtered = refilter(&index, kind, &filter, lens);
                            sel = 0;
                            if let Some(name) = &st.hero {
                                let (hash, label) = model(name)?;
                                hero = Some(crate::settings::Hero { hash, label });
                            }
                            crate::drivingpage::apply_state(&mut driving_page, &st)?;
                            if let Some(name) = &st.load {
                                if wb == Workbench::Level {
                                    // The page's reader finds it once the level is read.
                                } else if kind == Kind::Model {
                                    let (hash, label) = model(name)?;
                                    actions.push(Act::LoadModelHash(hash, label));
                                } else {
                                    // The tab's row by its label, opened as its click opens it.
                                    let rows = index.rows(kind);
                                    let vi = filtered
                                        .iter()
                                        .position(|&ri| rows[ri].label() == *name)
                                        .ok_or_else(|| format!("no {} row named {name:?}", kind.label()))?;
                                    sel = vi;
                                    actions.push(Act::LoadRow(vi));
                                    waits_on_text = rows[filtered[vi]].type_id == mercs2_formats::types::TYPE_ID_STRINGDB;
                                    if kind == Kind::Animation {
                                        waits_on_clip = Some((rows[filtered[vi]].hash, hero.is_some()));
                                    }
                                }
                            }
                            if let Some(n) = &st.face_pose {
                                actions.push(Act::FaceHold(Some(n.clone())));
                            }
                            if let Some(t) = st.face_time {
                                actions.push(Act::FaceTime(t));
                            }
                            if let Some(t) = st.fx_time {
                                actions.push(Act::FxTime(t));
                                depot_vfx_seek = Some(t);
                            }
                            inspector_scroll = st.inspector_scroll;
                            if let Some(g) = &st.group {
                                let by: Vec<(&str, crate::levelpage::GroupBy)> =
                                    crate::levelpage::GroupBy::ALL.iter().map(|g| (g.label(), *g)).collect();
                                level_page.group = pick("group", g, &by)?;
                            }
                            if let (Workbench::Level, Some(f)) = (wb, &st.filter) {
                                level_page.set_filter(f);
                            }
                            if let Some(m) = &st.mode {
                                let modes: Vec<(&str, crate::levelmap::Mode)> =
                                    crate::levelmap::Mode::ALL.iter().map(|m| (m.label(), *m)).collect();
                                level_page.map_ui.mode = pick("mode", m, &modes)?;
                            }
                            if let Some(t) = &st.tool {
                                let tools: Vec<(&str, crate::layerview::Tool)> =
                                    crate::layerview::Tool::ALL.iter().map(|t| (t.label().split(' ').next().unwrap_or_default(), *t)).collect();
                                level_tool = pick("tool", t, &tools)?;
                            }
                            if let Some(names) = &st.show {
                                let mut show = crate::layerview::Show::default();
                                let labels = show.switches().map(|(l, _)| l);
                                let on = crate::levelmap::switches(labels, names).map_err(|e| format!("show: {e}"))?;
                                for ((_, v), on) in show.switches().into_iter().zip(on) {
                                    *v = on;
                                }
                                level_show = show;
                            }
                            if let Some(b) = &st.board {
                                let boards: Vec<(&str, crate::levelpage::Board)> =
                                    crate::levelpage::Board::ALL.iter().map(|b| (b.label(), *b)).collect();
                                level_page.board = pick("board", b, &boards)?;
                            }
                            if let Some(g) = &st.grids {
                                level_page.map_ui.grids = crate::levelmap::switches(crate::levelmap::grid_labels(), g).map_err(|e| format!("grids: {e}"))?;
                            }
                            if let Some(l) = &st.lenses {
                                level_page.map_ui.lenses = crate::levelmap::switches(crate::levelmap::LENSES, l).map_err(|e| format!("lenses: {e}"))?;
                            }
                            // Applied once the movie is open: the movie's acts wait for it.
                            if let Some(n) = &st.export {
                                movie_acts.push(crate::movieview::Act::Isolate(n.clone()));
                            }
                            if let Some(p) = &st.stage_clip {
                                movie_acts.push(crate::movieview::Act::Focus(Some(p.clone())));
                            }
                            if let Some(dir) = &st.shipment {
                                qm.open_shipment(dir, qm_names.as_ref());
                                if qm.root().is_none() {
                                    return Err(format!("{}: {}", dir.display(), qm.status()));
                                }
                            }
                            if let Some(i) = st.contribution {
                                if i >= qm.contribution_count() {
                                    return Err(format!(
                                        "contribution {i} is past the Shipment's {}",
                                        qm.contribution_count()
                                    ));
                                }
                                qm_acts.push(crate::quartermaster::Act::Select(i));
                            }
                            if let Some(dir) = &st.depot {
                                // For this run: the capture exits before anything could save it.
                                cfg.depot_dir = Some(dir.clone());
                                depot_page.refresh(Some(dir), qm_names.as_ref());
                                if let Some(Err(e)) = &depot_page.ws {
                                    return Err(e.clone());
                                }
                            }
                            if let Some(name) = &st.draft_item {
                                // For this run, as `depot` is: the capture exits before anything could save it.
                                let ws = depot_page.workspace().ok_or("draft_item needs `depot`, a workspace that reads")?;
                                let item = ws.items.iter().find(|i| &i.name == name).ok_or_else(|| format!("no Depot item named {name}"))?;
                                level_draft.open(item.dir.clone());
                            }
                            if let Some(kind) = &st.depot_new {
                                let k = mercs2_quartermaster::manifest::Contribution::ALL_KINDS
                                    .iter()
                                    .find(|k| **k == kind.as_str())
                                    .ok_or_else(|| format!("{kind} is not a kind qm knows"))?;
                                depot_page.apply(crate::depotpage::Act::OpenNew, cfg.depot_dir.as_deref(), qm_names.as_ref());
                                depot_page.apply(crate::depotpage::Act::NewKind(k), cfg.depot_dir.as_deref(), qm_names.as_ref());
                            }
                            if let Some(name) = &st.depot_item {
                                let ws = depot_page.workspace().ok_or("depot_item needs depot")?;
                                match ws.items.iter().find(|i| &i.name == name) {
                                    Some(i) => {
                                        let dir = i.dir.clone();
                                        let world_file = crate::depotworld::first(i).map(|(_, s)| i.dir.join(s.file));
                                        let activation = crate::depotworld::activation(i).is_some();
                                        depot_page.world.shipped.set(st.depot_shipped);
                                        depot_page.tiny.tint.set(st.depot_tint);
                                        let fx_index = i.file.as_ref().ok().and_then(|f| f.contributions.iter().position(crate::depotfx::of));
                                        if let Some(index) = fx_index {
                                            if st.depot_shipped {
                                                depot_page.fx.set_side(dir.clone(), index, crate::depotfx::Side::Shipped);
                                            }
                                            if let Some(n) = st.depot_fx_emitter {
                                                depot_page.fx.set_node(dir.clone(), index, crate::depotfx::Node::Emitter(n));
                                            }
                                        } else if st.depot_fx_emitter.is_some() {
                                            return Err(format!("depot_fx_emitter: {name} holds no effect contribution"));
                                        }
                                        if let Some(s) = &st.depot_tiny_shown {
                                            use crate::depottiny::Shown;
                                            let shown = match s.as_str() {
                                                "intact" => Shown::Intact,
                                                "ruined" => Shown::Ruined,
                                                "objects" => Shown::Objects,
                                                other => return Err(format!("depot_tiny_shown: {other:?} is none of intact, ruined, objects")),
                                            };
                                            depot_page.tiny.shown.borrow_mut().insert(dir.clone(), shown);
                                        }
                                        if let Some(row) = st.depot_world_row {
                                            match (world_file, activation) {
                                                (Some(file), _) => {
                                                    depot_page.world.selected.borrow_mut().insert(file, row);
                                                }
                                                (None, true) => {
                                                    depot_page.world.shown_layer.borrow_mut().insert(dir.clone(), row);
                                                }
                                                (None, false) => return Err(format!("depot_world_row: {name} holds no world contribution")),
                                            }
                                        }
                                        depot_page.selected = Some(dir.clone());
                                        if st.depot_open {
                                            // As a click opens it, model load included.
                                            let open = crate::depotpage::Act::Open(dir.clone());
                                            if let Some(crate::depotpage::AppAct::LoadModel(h, l)) =
                                                depot_page.apply(open, cfg.depot_dir.as_deref(), qm_names.as_ref())
                                            {
                                                actions.push(Act::DepotLoadModel(h, l));
                                            }
                                        }
                                        if let Some(label) = &st.depot_pick {
                                            crate::kindform::open_for_capture(label);
                                        }
                                        if let Some([node, state]) = st.depot_state {
                                            depot_page.states.node = node;
                                            depot_page.states.state = state;
                                        }
                                        if st.depot_chain {
                                            chain_ui = Some((st.capture.clone(), st.settle_frames, dir.clone(), 0));
                                        }
                                    }
                                    None => {
                                        let all: Vec<&str> = ws.items.iter().map(|i| i.name.as_str()).collect();
                                        return Err(format!("no Depot item named {name}; the workspace holds {}", all.join(", ")));
                                    }
                                }
                            }
                            if let (Some(b), Some(d)) = (&st.bench, &st.donor) {
                                let benches = [
                                    (bench_page(crate::quartermaster::Craft::Rig).verb(), crate::quartermaster::Craft::Rig),
                                    (bench_page(crate::quartermaster::Craft::Conform).verb(), crate::quartermaster::Craft::Conform),
                                ];
                                let bench = pick("bench", b, &benches)?;
                                let (hash, label) = model(d)?;
                                actions.push(Act::Bench(bench, hash, label));
                            }
                            Ok(())
                        })();
                        if let Err(e) = applied {
                            eprintln!("--ui-state: {e}");
                            std::process::exit(2);
                        }
                        // The AUDIO keys wait for the tab's routing (read on a worker); the capture
                        // counts down once they are in. A run-only path waits for the reload it
                        // starts, through the same chains_dirty step a Settings click takes.
                        if st.run_wad.is_some() || st.run_data.is_some() {
                            if let Some(p) = &st.run_wad {
                                crate::chains::set_run_wad(p.clone());
                            }
                            if let Some(p) = &st.run_data {
                                crate::chains::set_run_data(p.clone());
                            }
                            chains_dirty = true;
                            reload_capture = Some((st.capture.clone(), st.settle_frames, boots_done));
                        } else if st.pick_level.is_some() {
                            level_want = st.pick_level.clone();
                            level_dirty = true;
                            reload_capture = Some((st.capture.clone(), st.settle_frames, boots_done));
                        } else if st.audio() {
                            audio_page.ensure_routes(std::path::Path::new(&wadpath));
                            audio_ui = Some(st);
                        } else if waits_on_text {
                            // A string table reads on a worker; the capture waits for it.
                            text_ui = Some((st.capture.clone(), st.settle_frames));
                        } else if wb == Workbench::Level {
                            // The level reads on a worker, and a layer's models load over frames.
                            level_ui = Some(st);
                        } else if let Some((clip, on_hero)) = waits_on_clip {
                            anim_ui = Some((st.capture.clone(), st.settle_frames, clip, on_hero, 0));
                        } else if let Some(name) = &st.script {
                            script_ui = Some((name.clone(), st.function.clone(), st.capture.clone(), st.settle_frames, 0));
                        } else if chain_ui.is_none() {
                            capture_to = Some((st.capture.clone(), st.settle_frames));
                        }
                    }
                    // A Depot item's check chain runs on a worker, started once the page has its game
                    // stack, as a click is; the capture waits for it.
                    if let Some((to, settle, dir, frames)) = &mut chain_ui {
                        *frames += 1;
                        if !depot_page.chain_asked(dir) && depot_page.has_game() {
                            depot_page.apply(crate::depotpage::Act::RunChain(dir.clone()), cfg.depot_dir.as_deref(), qm_names.as_ref());
                        }
                        if depot_page.chain_done(dir) {
                            capture_to = Some((to.clone(), *settle));
                            chain_ui = None;
                        } else if *frames > 60 * 120 {
                            eprintln!("--ui-state: the check chain of {} did not finish within 120 s of frames", dir.display());
                            std::process::exit(2);
                        }
                    }
                    // An ANIMS row: on a hero, wait until the clip has loaded on it (decoded or
                    // refused); without one, until the picker's skeletons have read. Frames are
                    // counted so a clip that never resolves is a failure, not a hang.
                    if let Some((to, settle, clip, on_hero, frames)) = &mut anim_ui {
                        *frames += 1;
                        let material = matches!(clip_infos.get(clip), Some(Ok(i)) if i.material.is_some());
                        let ready = if material {
                            true
                        } else if *on_hero {
                            preview.as_ref().is_some_and(|p| p.clip_cache.contains_key(clip))
                        } else {
                            skeletons.is_some() || skel_error.is_some()
                        };
                        if ready {
                            capture_to = Some((to.clone(), *settle));
                            anim_ui = None;
                        } else if *frames > 60 * 120 {
                            eprintln!("--ui-state: clip 0x{clip:08X} did not load within 120 s of frames");
                            std::process::exit(2);
                        }
                    }
                    if let Some((to, settle)) = &text_ui {
                        if let Some(e) = text_page.error() {
                            eprintln!("--ui-state: the string tables did not read: {e}");
                            std::process::exit(2);
                        }
                        if text_page.tables().is_some() {
                            capture_to = Some((to.clone(), *settle));
                            text_ui = None;
                        }
                    }
                    if let Some((name, function, to, settle, frames)) = &mut script_ui {
                        *frames += 1;
                        if missions_panel.has_reference() {
                            if let Err(e) = missions_panel.open_named(name, function.as_deref(), &lua_corpus) {
                                eprintln!("--ui-state: {e}");
                                std::process::exit(2);
                            }
                            capture_to = Some((to.clone(), *settle));
                            script_ui = None;
                        } else if *frames > 60 * 120 {
                            eprintln!("--ui-state: the Missions page's corpus did not load within 120 s of frames");
                            std::process::exit(2);
                        }
                    }
                    // The Level page: once the level is read, its layer opens; once that is in, its entity
                    // is selected; the map and a place on it wait for the map; and the capture waits for
                    // the layer's models.
                    if level_ui.is_some() && level_page.catalog().is_some() && !level_page.is_reading() {
                        let fail = |e: String| {
                            eprintln!("--ui-state: {e}");
                            std::process::exit(2);
                        };
                        if let Some(Err(e)) = level_page.catalog() {
                            fail(e.to_string());
                        }
                        let st = level_ui.as_mut().expect("checked above");
                        let on_map = level_page.map_ui.mode == crate::levelmap::Mode::Map
                            || st.place.is_some()
                            || level_page.group == crate::levelpage::GroupBy::Place;
                        let map_in = !on_map || level_page.map().is_some();
                        if let (true, Some(Err(e))) = (on_map, level_page.map()) {
                            fail(format!("the map: {e}"));
                        }
                        if let Some(name) = st.place.take_if(|_| map_in) {
                            let found = level_page.map().and_then(Result::ok).and_then(|m| {
                                m.places.as_ref().ok()?.iter().position(|p| p.label.eq_ignore_ascii_case(&name) || p.entity.eq_ignore_ascii_case(&name))
                            });
                            match found {
                                Some(i) => level_page.map_ui.place = Some(i),
                                None => fail(format!("no place named {name:?}")),
                            }
                        }
                        if !map_in {
                            // Waits for the map.
                        } else if let Some(n) = st.state.take() {
                            if let Err(e) = level_page.state_named(&n) {
                                fail(e);
                            }
                        } else if let Some([x, y]) = st.compare.take() {
                            let side = |n: &str| -> Result<crate::levelcompare::Side, String> {
                                let c = level_page.catalog().and_then(Result::ok).ok_or("the level's layers are still being read")?;
                                if let Some(i) = c.states.iter().position(|s| s.name.eq_ignore_ascii_case(n)) {
                                    return Ok(crate::levelcompare::Side::State(i));
                                }
                                let l = level_page.named(n)?;
                                Ok(crate::levelcompare::Side::Layer(l.hash))
                            };
                            match (side(&x), side(&y), &level_shown) {
                                (Ok(a), Ok(b), Some(src)) => {
                                    level_compare_ui.compare(&level_page, src, a, b);
                                    level_page.board = crate::levelpage::Board::Compare;
                                }
                                (Err(e), _, _) | (_, Err(e), _) => fail(e),
                                (_, _, None) => fail("no level is shown".into()),
                            }
                        } else if level_compare_ui.is_reading() {
                            // The comparison reads on a worker.
                        } else if let Some(t) = st.arc.take() {
                            let found = level_page.catalog().and_then(Result::ok).and_then(|c| {
                                c.arcs.iter().position(|a| a.targets.iter().any(|x| x.eq_ignore_ascii_case(&t)))
                            });
                            match (found, st.arc_step.unwrap_or(1)) {
                                (Some(i), step @ 1..=4) => {
                                    level_states_ui.arc = Some(i);
                                    level_states_ui.step = step - 1;
                                }
                                (Some(_), step) => fail(format!("arc_step {step} is not 1 to 4")),
                                (None, _) => fail(format!("no site arc has a target {t:?}")),
                            }
                        } else if let Some(g) = st.unfold.take() {
                            for g in &g {
                                if let Err(e) = level_page.unfold(g) {
                                    fail(e);
                                }
                            }
                        } else if let Some(name) = st.load.take() {
                            let opened = level_page.named(&name).map(|l| l.hash).and_then(|h| level_page.open(h));
                            if let Err(e) = opened {
                                fail(e);
                            }
                            level_ui_layer = true;
                        } else if level_ui_layer && layer_view.is_none() {
                            fail(status.clone());
                        } else if !level_beside_asked.is_empty() || layer_view.as_ref().is_some_and(|v| v.is_loading()) {
                            // A layer beside is being read, or the open one still loads.
                        } else if let Some(name) = st.beside.as_mut().and_then(|b| (!b.is_empty()).then(|| b.remove(0))) {
                            match level_page.named(&name).map(|l| l.hash) {
                                Ok(h) => {
                                    level_beside_asked.insert(h);
                                    if let Err(e) = level_page.open(h) {
                                        fail(e);
                                    }
                                }
                                Err(e) => fail(e),
                            }
                        } else if layer_beside.iter().any(|b| b.is_loading()) {
                            // The layers beside load.
                        } else if let Some(n) = st.entity.take() {
                            actions.push(Act::LayerEntity(n));
                        } else if level_page.map_ui.mode == crate::levelmap::Mode::View3d && layer_view.is_none() && !level_world.settled() {
                            // The world state streams in around the camera first.
                        } else if layer_view.as_ref().is_none_or(|v| !v.is_loading()) {
                            capture_to = Some((st.capture.clone(), st.settle_frames));
                            level_ui = None;
                        }
                    }
                    if let Some((to, settle, at)) = &reload_capture {
                        if phase == Phase::Ready && boots_done > *at {
                            capture_to = Some((to.clone(), *settle));
                            reload_capture = None;
                        }
                    }
                    if audio_ui.is_some() {
                        audio_page.poll();
                        if let Some(e) = audio_page.routes_error() {
                            eprintln!("--ui-state: the AUDIO tab's routing failed: {e}");
                            std::process::exit(2);
                        }
                        if audio_page.routes().is_some() {
                            let st = audio_ui.take().expect("checked above");
                            if let Err(e) = crate::audiopage::apply_state(&mut audio_page, &st) {
                                eprintln!("--ui-state: {e}");
                                std::process::exit(2);
                            }
                            capture_to = Some((st.capture.clone(), st.settle_frames));
                        }
                    }
                    // The Level page reads the level open in the stack, from the shipped game.
                    if wb == Workbench::Level && phase == Phase::Ready && !levels.is_empty() {
                        // `levels[0]` is the base archive's own level, which has no WAD of its own.
                        let shown = level.as_ref().unwrap_or(&levels[0]);
                        let source = crate::levelpage::Source {
                            vz_wad: wadpath.clone(),
                            level: shown.name.clone(),
                            own: (shown.name != levels[0].name).then(|| shown.wad.clone()),
                            saves: mercs2_formats::game_paths::saves_dir_from_env(),
                            saved: cfg.depot_dir.as_deref().map(|d| crate::levelstate::saved_dir(std::path::Path::new(d))),
                        };
                        level_shown = Some(source.clone());
                        level_page.show(source, || {
                            index.rows(Kind::Layer).iter().filter_map(|r| Some((r.hash, r.name.clone()?))).collect()
                        });
                    }
                    let mut level_acts: Vec<crate::levelpage::LevelAct> = Vec::new();
                    // The Level page shows its world state in 3D: no layer open, the 3D view chosen.
                    let level_state_3d = wb == Workbench::Level
                        && level_page.board == crate::levelpage::Board::World
                        && level_page.map_ui.mode == crate::levelmap::Mode::View3d
                        && layer_view.is_none();
                    let level_on_base = level_page.catalog().and_then(Result::ok).zip(levels.first()).is_some_and(|(c, l)| c.level == l.name);
                    let mut level_picked: Option<String> = None;
                    let mut saves_acts: Vec<crate::saves::Act> = Vec::new();
                    let mut depot_acts: Vec<crate::depotpage::Act> = Vec::new();
                    // The Depot reads the shipped game alone: `qm_stack[0]` is the base `vz.wad`; the
                    // overlays after it (`vz-patch.wad`, `--overlay`, a mounted level) are mod output.
                    depot_page.set_game(&qm_stack[..qm_stack.len().min(1)]);
                    // Copy to Shipment copies into the Shipment the Shipment page has open.
                    depot_page.shipment = qm.root().map(std::path::Path::to_path_buf);
                    level_draft_ui.shipment = depot_page.shipment.clone();
                    if level_draft_ui.missions.is_empty() {
                        if let Some(Ok(c)) = level_page.catalog() {
                            level_draft_ui.missions = c.missions.clone();
                        }
                    }
                    if let Some(player) = &depot_player {
                        if player.status().is_some() && (wb != Workbench::Depot || depot_page.open != depot_played_from.0 || qm_stack != depot_played_from.1) {
                            player.stop();
                        }
                        depot_page.sound.playing.set(player.status());
                    }
                    if (wb == Workbench::Depot || settings_section == SettingsSection::Depot)
                        && !depot_page.is_current(cfg.depot_dir.as_deref())
                    {
                        depot_page.refresh(cfg.depot_dir.as_deref(), qm_names.as_ref());
                    }
                    // Captured below inside `gui.run` so the saves reducer (which runs after the
                    // closure returns) can allocate egui textures for the hero-portrait render.
                    let mut pending_ctx: Option<egui::Context> = None;
                    let mut missions_acts: Vec<crate::missions::Act> = Vec::new();
                    let mut hovered_bone: Option<usize> = None;
                    // Skeleton workbench hover: (bone index, is_source_tree). Resolved to a viewer
                    // highlight in the PREVIEW's current space (source before Apply, target after).
                    let mut hover_skel: Option<(usize, bool)> = None;
                    if inventory_dirty {
                        vehicle_inventory = build_donor_inventory(&index, None);
                        inventory_dirty = false;
                    }
                    // The workbench whose PANELS and MARKERS to draw this frame. Taken ONCE per
                    // frame, before the GUI runs, so the panels, the viewport HUD and the 3D marker
                    // passes cannot disagree about which bench is showing when an action switches
                    // page mid-frame.
                    let eff = wb;
                    let rail_lit = wb.rail_entry();
                    use crate::gui::theme;
                    if !wadpath.is_empty() {
                        live_page.set_wad(&wadpath);
                    }
                    if (eff == Workbench::Live) != live_was_open {
                        live_was_open = eff == Workbench::Live;
                        live_page.set_open(live_was_open);
                        if live_was_open {
                            live_page.mirror.enter(&mut scene);
                        } else {
                            live_page.mirror.leave(&mut scene);
                        }
                    }
                    gui.run(|root| {
                        let ctx = &root.ctx().clone();
                        // ── COMMAND BAR: identity + breadcrumb (left) · scene I/O (right). Only
                        // GLOBAL actions live here; contextual verbs are on the viewport verb-bar. ──
                        egui::Panel::top("cmdbar")
                            .exact_size(48.0)
                            .frame(crate::gui::panel_frame(
                                egui::Frame::side_top_panel(&ctx.global_style())
                                    .inner_margin(egui::Margin { left: 14, right: 14, top: 0, bottom: 0 }),
                                crate::gui::SeparatorEdge::Bottom,
                            ))
                            .show(root, |ui| {
                            ui.horizontal_centered(|ui| {
                                theme::brand_mark(ui);
                                ui.add_space(6.0);
                                ui.label(theme::disp_text("MERCS 2", theme::style_title(), theme::TX));
                                ui.label(theme::disp_text("WORKSHOP", theme::style_eyebrow(), theme::FAINT));
                                ui.separator();
                                // A bench works on one contribution of the open Shipment, so its
                                // breadcrumb is that path — SHIPMENTS › shipment › contribution ›
                                // BENCH — and every crumb but the bench leads back to the Shipment.
                                if wb.is_craft() {
                                    let crumb = |ui: &mut egui::Ui, text: egui::RichText| {
                                        ui.add(egui::Button::new(text).frame(false)).on_hover_text("Back to the Shipment").clicked()
                                    };
                                    let sep = |ui: &mut egui::Ui| {
                                        ui.label(egui::RichText::new("\u{203a}").color(theme::LINE2));
                                    };
                                    let mut back = crumb(ui, theme::disp_text("SHIPMENTS", theme::style_eyebrow(), theme::DIM));
                                    sep(ui);
                                    match qm.root() {
                                        Some(root) => {
                                            let leaf = root.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                                            back |= crumb(ui, egui::RichText::new(leaf).color(theme::TX));
                                        }
                                        None => {
                                            ui.label(egui::RichText::new("no shipment").weak());
                                        }
                                    }
                                    if let Some(name) = craft_subject.and_then(|i| qm.contribution_title(i)) {
                                        sep(ui);
                                        back |= crumb(ui, egui::RichText::new(name).color(theme::TX));
                                    }
                                    sep(ui);
                                    ui.label(theme::disp_text(wb.verb().to_uppercase(), theme::style_eyebrow(), theme::BRASS));
                                    if back {
                                        wb = Workbench::Quartermaster;
                                    }
                                } else {
                                    ui.label(theme::disp_text(wb.verb().to_uppercase(), theme::style_eyebrow(), theme::FAINT));
                                    // The breadcrumb names what the PAGE is working on. On the
                                    // Shipment page that is the Shipment — showing the previewed
                                    // model instead pointed at whatever Inspect happened to be holding.
                                    if wb == Workbench::Quartermaster {
                                        if let Some(root) = qm.root() {
                                            ui.label(
                                                egui::RichText::new(
                                                    root.file_name()
                                                        .map(|s| s.to_string_lossy().to_string())
                                                        .unwrap_or_default(),
                                                )
                                                .strong(),
                                            );
                                        } else {
                                            ui.label(egui::RichText::new("no shipment").weak());
                                        }
                                    } else if wb == Workbench::Level {
                                        if !levels.is_empty() {
                                            level_picked = level_picker(ui, &levels, &level).or(level_picked.take());
                                        }
                                        ui.add_space(8.0);
                                        for b in crate::levelpage::Board::ALL {
                                            let on = level_page.board == b;
                                            if ui.selectable_label(on, b.label()).clicked() && !on {
                                                level_acts.push(crate::levelpage::LevelAct::Board(b));
                                            }
                                        }
                                        let open = crate::levelpage::breadcrumb(&level_page, layer_view.as_ref().map(|v| v.hash));
                                        let map = match level_page.board {
                                            crate::levelpage::Board::States => Some("World state"),
                                            crate::levelpage::Board::Compare => Some("Compare"),
                                            crate::levelpage::Board::Checks => Some("Checks"),
                                            crate::levelpage::Board::Draft => Some("Draft"),
                                            crate::levelpage::Board::World => (level_page.map_ui.mode == crate::levelmap::Mode::Map).then_some("World map"),
                                        };
                                        for name in map.into_iter().chain(open) {
                                            ui.label(egui::RichText::new("\u{203a}").color(theme::LINE2));
                                            ui.label(egui::RichText::new(name).color(theme::TX));
                                        }
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                                level_acts.extend(crate::levelpage::state_picker(ui, &mut level_page));
                                            });
                                        });
                                    } else if wb == Workbench::Inspect && kind == Kind::Audio {
                                        ui.label(
                                            egui::RichText::new(crate::audiopage::crumb(&audio_page).join(" \u{203a} "))
                                                .color(theme::TX),
                                        );
                                    } else if wb == Workbench::Inspect {
                                        let loaded = preview.as_ref().map(|p| p.label.as_str());
                                        ui.label(
                                            egui::RichText::new(inspect_crumb(kind, lens, loaded).join(" \u{203a} "))
                                                .color(theme::TX),
                                        );
                                        if let Some(p) = &preview {
                                            ui.label(
                                                egui::RichText::new(format!("0x{:08X}", p.hash))
                                                    .monospace()
                                                    .color(theme::BRASS_DK),
                                            );
                                        }
                                    } else if wb == Workbench::Domain(crate::domain::Domain::Driving) {
                                        let class = preview.as_ref().and_then(|p| index.models().iter().find(|r| r.hash == p.hash)).map(|r| r.category());
                                        ui.label(
                                            egui::RichText::new(crate::drivingpage::crumb(&driving_page, class).join(" \u{203a} "))
                                                .color(theme::TX),
                                        );
                                    } else if wb == Workbench::Settings {
                                        ui.label(egui::RichText::new(settings_section.label()).color(theme::TX));
                                    } else if wb == Workbench::Depot {
                                        let at = depot_page.selected_item().map_or("All items", |i| i.name.as_str());
                                        ui.label(egui::RichText::new(at).color(theme::TX));
                                    } else if let Some(p) = &preview {
                                        ui.label(egui::RichText::new(&p.label).strong());
                                        ui.label(
                                            egui::RichText::new(format!("0x{:08X}", p.hash))
                                                .monospace()
                                                .color(theme::BRASS_DK),
                                        );
                                    }
                                }
                            });
                        });
                        // ── Export dialog: the name, format and folder an export writes, then Export.
                        if let Some(d) = export_dialog.as_mut() {
                            let mut open = true;
                            egui::Window::new("Export")
                                .id(egui::Id::unique("export_dialog"))
                                .collapsible(false)
                                .auto_sized()
                                .max_width(theme::FIT_WINDOW_W)
                                .open(&mut open)
                                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                                .show(ctx, |ui| {
                                    ui.set_width(420.0);
                                    ui.label(theme::disp_text(d.label.to_uppercase(), theme::style_eyebrow(), theme::BRASS));
                                    ui.add_space(6.0);
                                    let name_state = if d.name.trim().is_empty() { theme::FieldState::Bad } else { theme::FieldState::Neutral };
                                    theme::text_field(ui, "Name", &mut d.name, "folder name", name_state);
                                    ui.add_space(6.0);
                                    theme::eyebrow(ui, "Format");
                                    for f in ExportFormat::ALL {
                                        let why = d.refusal(f);
                                        let r = ui
                                            .add_enabled_ui(why.is_none(), |ui| ui.radio_value(&mut d.format, f, f.label()))
                                            .inner;
                                        if let Some(w) = why {
                                            r.on_disabled_hover_text(w);
                                        }
                                        ui.label(egui::RichText::new(f.what()).small().color(theme::DIM));
                                    }
                                    ui.add_space(6.0);
                                    theme::eyebrow(ui, "Folder");
                                    ui.horizontal(|ui| {
                                        ui.label(egui::RichText::new(d.folder.display().to_string()).monospace().color(theme::TX));
                                        if ui.button("Choose\u{2026}").clicked() {
                                            actions.push(Act::ExportFolder);
                                        }
                                    });
                                    let suffix = d.outfit.map(|n| format!("_outfit{}", n + 1)).unwrap_or_default();
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "writes {}",
                                            d.folder.join(format!("{}{suffix}", export_dir_name(&d.name))).display()
                                        ))
                                        .small()
                                        .color(theme::FAINT),
                                    );
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        let ready = !d.name.trim().is_empty() && d.refusal(d.format).is_none() && exporter.is_none();
                                        if theme::primary_button(ui, "Export", ready).clicked() {
                                            actions.push(Act::RunExport);
                                        }
                                        if exporter.is_some() {
                                            ui.label(egui::RichText::new("another export is still running").small().color(theme::DIM));
                                        }
                                    });
                                });
                            if !open {
                                export_dialog = None;
                            }
                        }
                        // ── Background-export modal: a centered "Exporting…" card while the worker
                        // decodes the clip set. Request a repaint each frame so the poll above keeps
                        // running (and the spinner animates) even without pointer input. ──
                        if let Some(e) = &exporter {
                            ctx.request_repaint();
                            egui::Window::new("Exporting")
                                .collapsible(false)
                                .auto_sized()
                                .max_width(theme::FIT_WINDOW_W)
                                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                                .show(ctx, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.add(egui::Spinner::new().size(16.0));
                                        ui.add_space(6.0);
                                        ui.label(format!("Exporting {} — decoding animation set…", e.label));
                                    });
                                    ui.add_space(2.0);
                                    ui.label(
                                        egui::RichText::new("Depending on the number of animations, this might take several minutes")
                                            .weak(),
                                    );
                                });
                        }
                        // ── ACTIVITY RAIL: pick the workbench. The viewport/camera never reset when
                        // this changes — only the navigator + inspector reconfigure. ──
                        // As the Rail design draws it: the numbered workbenches from the top, Live
                        // and Log pinned to the foot.
                        egui::Panel::left("rail")
                            .exact_size(theme::RAIL_W)
                            .resizable(false)
                            .frame(crate::gui::panel_frame(
                                egui::Frame::NONE.fill(theme::G0).inner_margin(egui::Margin::symmetric(0, 6)),
                                crate::gui::SeparatorEdge::Right,
                            ))
                            .show(root, |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                // The foot is laid out first so it keeps its place however tall the
                                // window is.
                                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                                    let log_item = theme::RailItem {
                                        index: None,
                                        label: Workbench::LOG_LABEL,
                                        icon: theme::RailIcon::Log,
                                        on: false,
                                        badge: None,
                                        dot: None,
                                        locked: None,
                                    };
                                    if theme::rail_item(ui, &log_item) {
                                        log_open = !log_open;
                                    }
                                    // While a chain has no answer every page but Settings is
                                    // locked: there is nothing loaded for it to show.
                                    let lock = (phase == Phase::Setup).then(|| {
                                        if game_chain.in_use().is_none() || matches!(boot_fail, Some((Which::Game, _))) {
                                            "Set the game archive first"
                                        } else {
                                            "Set the reference data first"
                                        }
                                    });
                                    // A paused game shows here on every page: the debugger holds it until
                                    // someone resumes it, and only this cell is always on screen.
                                    let paused = debugger.paused();
                                    let live_item = theme::RailItem {
                                        index: None,
                                        label: if paused { "Paused" } else { Workbench::Live.label() },
                                        icon: Workbench::Live.icon(),
                                        on: wb == Workbench::Live,
                                        badge: None,
                                        dot: Some(if paused {
                                            theme::live::AMBER
                                        } else if live_page.link.up() {
                                            theme::GOOD
                                        } else {
                                            theme::LINE2
                                        }),
                                        locked: lock,
                                    };
                                    if theme::rail_item(ui, &live_item) {
                                        wb = Workbench::Live;
                                    }
                                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                        theme::scroll_vertical().auto_shrink([false, false]).show(ui, |ui| {
                                            ui.spacing_mut().item_spacing.y = 1.0;
                                            for (i, w) in Workbench::ALL.iter().enumerate() {
                                                let item = theme::RailItem {
                                                    index: Some(i + 1),
                                                    label: w.label(),
                                                    icon: w.icon(),
                                                    on: rail_lit == *w,
                                                    // The Shipment carries a count of what BLOCKS, so
                                                    // the gate is visible from whatever page you are on.
                                                    badge: (*w == Workbench::Quartermaster).then(|| qm.blocking_count()),
                                                    dot: None,
                                                    locked: lock.filter(|_| *w != Workbench::Settings),
                                                };
                                                if theme::rail_item(ui, &item) {
                                                    wb = *w;
                                                }
                                            }
                                        });
                                    });
                                });
                            });
                        egui::Panel::bottom("status")
                            .frame(crate::gui::panel_frame(
                                egui::Frame::side_top_panel(&ctx.global_style())
                                    .inner_margin(egui::Margin::symmetric(14, 4)),
                                crate::gui::SeparatorEdge::Top,
                            ))
                            .show(root, |ui| {
                            ui.horizontal(|ui| {
                                // On the Saves workbench with a selection, the status bar
                                // speaks about the loaded `.profile` instead of the workshop's
                                // asset-load state — matches the mockup's "LOADED · 13,404 B ·
                                // checksum ok · payload inflated". Falls through to the normal
                                // workshop status for every other page and for Saves with no
                                // selection.
                                let saves_banner = (wb == Workbench::Saves)
                                    .then(|| crate::saves::saves_status_banner(&saves))
                                    .flatten();
                                if wb == Workbench::Live {
                                    crate::live::status(ui, &live_page);
                                } else if wb == Workbench::Depot && phase != Phase::Setup {
                                    crate::depotpage::status(ui, &depot_page);
                                } else if let (true, Some(line)) = (
                                    wb == Workbench::Domain(crate::domain::Domain::Driving) && phase != Phase::Setup,
                                    crate::drivingpage::status(&driving_page),
                                ) {
                                    theme::status_dot(ui, "Ready", theme::GOOD);
                                    ui.separator();
                                    ui.label(egui::RichText::new(line).color(theme::DIM).small());
                                } else if let Some((dot_color, dot_text, detail)) = saves_banner {
                                    theme::status_dot(ui, dot_text, dot_color);
                                    ui.separator();
                                    ui.label(egui::RichText::new(detail).color(theme::DIM).small());
                                } else if phase == Phase::Setup {
                                    // What is missing, named: the footer is the one line every page shows.
                                    let mut missing = Vec::new();
                                    if game_chain.in_use().is_none() || matches!(boot_fail, Some((Which::Game, _))) {
                                        missing.push("the game archive");
                                    }
                                    if (data_chain.in_use().is_none() && !data_chain.is_empty())
                                        || matches!(boot_fail, Some((Which::Data, _)))
                                    {
                                        missing.push("the reference data");
                                    }
                                    theme::status_dot(ui, "Setup", theme::BAD);
                                    ui.separator();
                                    ui.label(
                                        egui::RichText::new(format!("Set {} to load the game", missing.join(" and ")))
                                            .color(theme::DIM)
                                            .small(),
                                    );
                                } else {
                                    theme::status_dot(ui, "Ready", theme::GOOD);
                                    ui.separator();
                                    // While a voice-over line plays, the bar says which and from where.
                                    match vo_player.as_ref().and_then(|p| p.status()) {
                                        Some(s) => {
                                            let verb = if s.paused { "paused" } else { "playing" };
                                            let from = match &vo_from {
                                                Some((clip, from)) if *clip == s.clip => from.clone(),
                                                _ => format!("{:05} from vo_stream.english.pws", s.clip),
                                            };
                                            ui.label(egui::RichText::new(format!("{verb} {from}")).color(theme::DIM).small());
                                        }
                                        None => {
                                            ui.label(egui::RichText::new(status.as_str()).color(theme::DIM).small());
                                        }
                                    }
                                }
                                // Bottom-right: background work in flight (clip decodes,
                                // mod publishing).
                                let n = clip_loader.inflight.len();
                                let publishing = publisher.is_some();
                                if n > 0 || publishing {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let mut parts: Vec<String> = Vec::new();
                                            if publishing {
                                                parts.push("publishing mod wad…".into());
                                            }
                                            if n == 1 {
                                                parts.push("loading clip…".into());
                                            } else if n > 1 {
                                                parts.push(format!("loading {n} clips…"));
                                            }
                                            ui.weak(parts.join(" · "));
                                            ui.spinner();
                                        },
                                    );
                                }
                            });
                        });
                        // ── NAVIGATOR (left): the current workbench's list. The viewport keeps its
                        // camera when the workbench changes; only this + the inspector reconfigure. ──
                        // Live has its own header and panels, and its own camera.
                        // Held at the width the user dragged it to: content never resizes it.
                        if eff == Workbench::Live {
                            crate::live::header(root, &mut live_page);
                            crate::live::left(root, &mut live_page);
                        } else {
                          crate::gui::held_side_panel(
                            root,
                            crate::gui::Side::Left,
                            "navigator",
                            egui::Rangef::new(220.0, 360.0),
                            &mut navigator_width,
                            egui::Frame::side_top_panel(&ctx.global_style())
                                .inner_margin(egui::Margin { left: 13, right: 10, top: 12, bottom: 0 }),
                            |ui| {
                          match eff {
                            Workbench::Live => unreachable!("Live has no navigator"),
                            Workbench::Quartermaster => {
                                qm_acts.extend(crate::quartermaster::navigator(ui, &qm));
                            }
                            Workbench::Saves => {
                                saves_acts.extend(crate::saves::navigator(ui, &saves));
                            }
                            Workbench::Depot => {
                                depot_acts.extend(crate::depotpage::navigator(ui, &depot_page, qm_names.as_ref()));
                            }
                            Workbench::Level => {
                                let open = layer_view.as_ref().map(|v| v.hash);
                                let shown: Vec<u32> = open.into_iter().chain(layer_beside.iter().map(|v| v.hash)).collect();
                                let sources = crate::kindform::Sources { index: Some(&index), corpus: &lua_corpus, names: qm_names.as_ref(), levels: &levels };
                                let mut beside: Option<u32> = None;
                                let acts = crate::levelpage::navigator(ui, &mut level_page, open, &sources, &mut |ui, l| {
                                    if open.is_some() && !shown.contains(&l.hash) {
                                        if ui.button("Show beside the open layer").clicked() {
                                            beside = Some(l.hash);
                                            ui.close();
                                        }
                                        ui.separator();
                                    }
                                    layer_menu(ui, l.hash, &l.label, l.named, &mut actions)
                                });
                                level_acts.extend(acts);
                                level_acts.extend(beside.map(crate::levelpage::LevelAct::OpenBeside));
                            }
                            Workbench::Inspect => {
                            let before = (kind, filter.clone(), lens);
                            ui.horizontal(|ui| {
                                ui.label(theme::disp_text("ASSETS", theme::style_title(), theme::TX));
                                if levels.len() > 1 {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        level_picked = level_picker(ui, &levels, &level).or(level_picked.take());
                                    });
                                }
                            });
                            ui.add_space(8.0);
                            // Segmented Models / Textures toggle — two EQUAL-width segments, each a
                            // centred "LABEL  count" unit, the active one filled. Custom-drawn so the
                            // segments are exactly half the pill and the text is truly centred.
                            // Eight categories now, so the old two-EQUAL-segment pill does not
                            // fit: they WRAP, and an empty category is dimmed but still listed —
                            // "this game has no X" is information, and hiding it would make the
                            // catalog look like it only knows about the types it happens to have.
                            egui::Frame::NONE
                                .fill(theme::G0)
                                .corner_radius(egui::CornerRadius::same(7))
                                .inner_margin(egui::Margin::same(4))
                                .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::new(1.0, theme::LINE), 0.0)
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(3.0, 3.0);
                                    ui.horizontal_wrapped(|ui| {
                                        for k in Kind::TABS {
                                            let count = index.count(k);
                                            let on = kind == k;
                                            let name = k.short();
                                            let p0 = ui.painter();
                                            let g_name = p0.layout_no_wrap(
                                                name.to_uppercase(),
                                                theme::font(&theme::style_eyebrow()),
                                                theme::TX,
                                            );
                                            let g_cnt = p0.layout_no_wrap(
                                                commafy(count),
                                                theme::font(&egui::TextStyle::Monospace),
                                                theme::FAINT,
                                            );
                                            let gap = 5.0;
                                            let w = g_name.size().x + gap + g_cnt.size().x + 14.0;
                                            let (rect, resp) = ui.allocate_exact_size(
                                                egui::vec2(w, 24.0),
                                                egui::Sense::click(),
                                            );
                                            let empty = count == 0;
                                            let p = ui.painter();
                                            let fill = if on {
                                                theme::G3
                                            } else if resp.hovered() && !empty {
                                                theme::G2
                                            } else {
                                                egui::Color32::TRANSPARENT
                                            };
                                            p.rect_filled(rect, egui::CornerRadius::same(5), fill);
                                            let name_col = if on {
                                                theme::TX
                                            } else if empty {
                                                theme::FAINT
                                            } else {
                                                theme::DIM
                                            };
                                            let cnt_col = if on { theme::BRASS } else { theme::FAINT };
                                            let (nsz, csz) = (g_name.size(), g_cnt.size());
                                            let x0 = rect.center().x - (nsz.x + gap + csz.x) / 2.0;
                                            let cy = rect.center().y;
                                            p.galley(egui::pos2(x0, cy - nsz.y / 2.0), g_name, name_col);
                                            p.galley(
                                                egui::pos2(x0 + nsz.x + gap, cy - csz.y / 2.0),
                                                g_cnt,
                                                cnt_col,
                                            );
                                            // Say what the category previews as, so a browse-only
                                            // one is understood before it is clicked.
                                            let resp = match k.preview() {
                                                crate::index::Preview::Render => {
                                                    resp.on_hover_text("previews on the pedestal")
                                                }
                                                crate::index::Preview::Plate => {
                                                    resp.on_hover_text("previews as a texture plate")
                                                }
                                                crate::index::Preview::View(what) => resp.on_hover_text(what),
                                                crate::index::Preview::None(why) => resp
                                                    .on_hover_text(format!("browse only — {why}")),
                                            };
                                            if resp.clicked() && !empty {
                                                kind = k;
                                            }
                                        }
                                    });
                                });
                            // The Lens: the Models list narrowed to one domain's models — the
                            // domains that are not rail pages of their own.
                            if kind == Kind::Model {
                                ui.add_space(8.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    ui.label(theme::disp_text("LENS", theme::style_eyebrow(), theme::FAINT));
                                    ui.add_space(4.0);
                                    let models = index.models();
                                    for d in std::iter::once(None).chain(Workbench::lenses().into_iter().map(Some)) {
                                        let n = models.iter().filter(|r| index.in_level(r) && in_lens(d, r)).count();
                                        let name = d.map_or("All", |d| d.label());
                                        if theme::lens_pill(ui, name, &commafy(n), lens == d).clicked() {
                                            lens = d;
                                        }
                                    }
                                });
                            }
                            ui.add_space(7.0);
                            // Filter with a search glyph. The Audio tab searches its clips instead.
                            if kind != Kind::Audio {
                                theme::filter_field(ui, &mut filter);
                            }
                            if before.0 != kind || before.1 != filter || before.2 != lens {
                                filtered = refilter(&index, kind, &filter, lens);
                                sel = 0;
                            }
                            ui.add_space(6.0);
                            // Audio is the Audio page: the voice-over lines by the banks that play
                            // them, routed from English.wad, rather than the opaque bank assets.
                            if kind == Kind::Audio {
                                audio_page.ensure_routes(std::path::Path::new(&wadpath));
                                audio_acts.extend(crate::audiopage::navigator(ui, &audio_page));
                            } else {
                            // Grouped display: category headers interleaved with rows, all one line
                            // high so `show_rows` still virtualizes the (3000+ row) models list.
                            // `filtered` is category-sorted; a header opens each new run. `Disp::Row`
                            // carries the position in `filtered` so selection/keyboard stay unchanged.
                            // A header is (fold key, text, row count, depth): depth 1 is a sub-group.
                            enum Disp {
                                Header(String, String, usize, u8),
                                Row(usize),
                            }
                            let mut display: Vec<Disp> = Vec::with_capacity(filtered.len() + 32);
                            // The row text of a name-grouped row (what its groups leave of the name)
                            // and whether it sits in a sub-group, by position in `filtered`.
                            let mut grouped_rows: Vec<(String, bool)> = Vec::new();
                            if kind == Kind::Model {
                                let rows = index.rows(kind);
                                let groups: Vec<String> = filtered
                                    .iter()
                                    .map(|&ri| list_group(&rows[ri], lens, &index.faction_labels))
                                    .collect();
                                let mut counts: HashMap<&str, usize> = HashMap::new();
                                for g in &groups {
                                    *counts.entry(g.as_str()).or_default() += 1;
                                }
                                let mut last: Option<&str> = None;
                                for (vi, g) in groups.iter().enumerate() {
                                    if last != Some(g.as_str()) {
                                        display.push(Disp::Header(g.clone(), g.clone(), counts[g.as_str()], 0));
                                        last = Some(g.as_str());
                                    }
                                    // A collapsed group keeps its header but drops its rows.
                                    if !collapsed_cats.contains(g) {
                                        display.push(Disp::Row(vi));
                                    }
                                }
                            } else if name_grouped(kind) {
                                let rows = index.rows(kind);
                                // Fold keys carry the tab, so folding PMC here leaves the models' PMC open.
                                let keys: Vec<(String, Option<(String, String)>, crate::index::NameGroup)> = filtered
                                    .iter()
                                    .map(|&ri| {
                                        let g = crate::index::row_group(kind, rows[ri].name.as_deref());
                                        let head = format!("{}:{}", kind.label(), g.header);
                                        let sub = g.sub.as_ref().map(|s| (format!("{head} › {s}"), s.clone()));
                                        (head, sub, g)
                                    })
                                    .collect();
                                let mut counts: HashMap<&str, usize> = HashMap::new();
                                for (head, sub, _) in &keys {
                                    *counts.entry(head.as_str()).or_default() += 1;
                                    if let Some((k, _)) = sub {
                                        *counts.entry(k.as_str()).or_default() += 1;
                                    }
                                }
                                let (mut last_head, mut last_sub): (Option<&str>, Option<&str>) = (None, None);
                                for (vi, (head, sub, g)) in keys.iter().enumerate() {
                                    let short = if g.short.is_empty() { rows[filtered[vi]].label() } else { g.short.clone() };
                                    grouped_rows.push((short, sub.is_some()));
                                    if last_head != Some(head.as_str()) {
                                        display.push(Disp::Header(head.clone(), g.header.clone(), counts[head.as_str()], 0));
                                        last_head = Some(head.as_str());
                                        last_sub = None;
                                    }
                                    if collapsed_cats.contains(head) {
                                        continue;
                                    }
                                    if let Some((k, s)) = sub {
                                        if last_sub != Some(k.as_str()) {
                                            display.push(Disp::Header(k.clone(), s.clone(), counts[k.as_str()], 1));
                                            last_sub = Some(k.as_str());
                                        }
                                        if collapsed_cats.contains(k) {
                                            continue;
                                        }
                                    }
                                    display.push(Disp::Row(vi));
                                }
                            } else {
                                for vi in 0..filtered.len() {
                                    display.push(Disp::Row(vi));
                                }
                            }
                            let row_h = 19.0_f32.max(ui.text_style_height(&egui::TextStyle::Body));
                            // A selection that moved since the last frame (keys, F4, a state file)
                            // is scrolled just into view; a click lands on a row already in view.
                            let mut list_area = theme::scroll_vertical().auto_shrink([false, false]);
                            if list_follow.0 != Some(sel) {
                                if let Some(di) = display.iter().position(|d| matches!(d, Disp::Row(v) if *v == sel)) {
                                    let step = row_h + ui.spacing().item_spacing.y;
                                    let (top, (off, view_h)) = (di as f32 * step, list_follow.1);
                                    // A row put on top brings the headers right above it along.
                                    let mut first = di;
                                    while first > 0 && matches!(display[first - 1], Disp::Header(..)) {
                                        first -= 1;
                                    }
                                    // No viewport measured yet (the first frame): put the row on top.
                                    if view_h <= 0.0 || top < off {
                                        list_area = list_area.vertical_scroll_offset(first as f32 * step);
                                    } else if top + step > off + view_h {
                                        list_area = list_area.vertical_scroll_offset(top + step - view_h);
                                    }
                                }
                            }
                            let list_out = list_area.show_rows(
                                ui,
                                row_h,
                                display.len(),
                                |ui, range| {
                                    for di in range {
                                        let vi = match &display[di] {
                                            Disp::Header(cat, text, n, depth) => {
                                                let is_collapsed = collapsed_cats.contains(cat);
                                                // Lay the header out, filling the row so the WHOLE
                                                // line is the click target, then sense a click on its
                                                // rect to toggle the fold.
                                                let ir = ui.horizontal(|ui| {
                                                    ui.add_space(SUB_INDENT * f32::from(*depth));
                                                    let (r, _) = ui.allocate_exact_size(
                                                        egui::vec2(7.0, 7.0),
                                                        egui::Sense::hover(),
                                                    );
                                                    let c = r.center();
                                                    // ▶ when collapsed, ▼ when expanded.
                                                    let tri = if is_collapsed {
                                                        vec![
                                                            c + egui::vec2(-2.5, -3.5),
                                                            c + egui::vec2(3.0, 0.0),
                                                            c + egui::vec2(-2.5, 3.5),
                                                        ]
                                                    } else {
                                                        vec![
                                                            c + egui::vec2(-3.5, -2.5),
                                                            c + egui::vec2(3.5, -2.5),
                                                            c + egui::vec2(0.0, 3.0),
                                                        ]
                                                    };
                                                    ui.painter().add(egui::Shape::convex_polygon(
                                                        tri,
                                                        theme::BRASS_DK,
                                                        egui::Stroke::NONE,
                                                    ));
                                                    ui.label(theme::disp_text(
                                                        text.clone(),
                                                        theme::style_eyebrow(),
                                                        theme::FAINT,
                                                    ));
                                                    ui.label(
                                                        egui::RichText::new(n.to_string())
                                                            .monospace()
                                                            .color(theme::FAINT),
                                                    );
                                                    // Claim the rest of the row so the click target
                                                    // (and any hover fill) spans the full width.
                                                    ui.allocate_space(egui::vec2(
                                                        ui.available_width(),
                                                        1.0,
                                                    ));
                                                });
                                                let resp = ui
                                                    .interact(
                                                        ir.response.rect,
                                                        egui::Id::unique(("asset_cat_hdr", cat)),
                                                        egui::Sense::click(),
                                                    )
                                                    .on_hover_cursor(
                                                        egui::CursorIcon::PointingHand,
                                                    );
                                                if resp.clicked() {
                                                    if is_collapsed {
                                                        collapsed_cats.remove(cat);
                                                    } else {
                                                        collapsed_cats.insert(cat.clone());
                                                    }
                                                }
                                                continue;
                                            }
                                            Disp::Row(vi) => *vi,
                                        };
                                        let r = &index.rows(kind)[filtered[vi]];
                                        let (hash, label) = (r.hash, r.label());
                                        let cat = if kind == Kind::Model { r.category() } else { "" };
                                        // `+ ` marks an overlay's row; a side WAD's names its WAD after.
                                        let side = r.src >= w.wads.len();
                                        let mark = if r.src > 0 && !side { "+ " } else { "" };
                                        // A name-grouped row reads what its groups leave of the name.
                                        let (shown, in_sub) = match grouped_rows.get(vi) {
                                            Some((short, in_sub)) => (short.as_str(), *in_sub),
                                            None => (label.as_str(), false),
                                        };
                                        let row = ui
                                            .horizontal(|ui| {
                                                if kind == Kind::Model {
                                                    ui.add_space(2.0);
                                                    row_icon(ui, cat, 15.0);
                                                    ui.add_space(5.0);
                                                }
                                                if in_sub {
                                                    ui.add_space(SUB_INDENT);
                                                }
                                                let mut text = egui::text::LayoutJob::default();
                                                let body = egui::TextFormat {
                                                    font_id: egui::TextStyle::Body.resolve(ui.style()),
                                                    color: ui.visuals().text_color(),
                                                    ..Default::default()
                                                };
                                                text.append(&format!("{mark}{shown}"), 0.0, body.clone());
                                                if side {
                                                    text.append(&w.tag(r.src), 0.0, egui::TextFormat { color: theme::FAINT, ..body });
                                                }
                                                // A row is never wider than the list: a long name is cut
                                                // at the edge, and its hover shows it whole.
                                                let full = text.text.clone();
                                                let needed = ui.fonts_mut(|f| f.layout_job(text.clone())).size().x
                                                    + 2.0 * ui.spacing().button_padding.x;
                                                let cut = needed > ui.available_width();
                                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                                let resp = ui.selectable_label(vi == sel, text);
                                                // A shortened (name-grouped) row always offers its whole name.
                                                if cut {
                                                    resp.on_hover_text(full)
                                                } else if shown != label {
                                                    resp.on_hover_text(&label)
                                                } else {
                                                    resp
                                                }
                                            })
                                            .inner;
                                        if row.clicked() {
                                            sel = vi;
                                            actions.push(Act::LoadRow(vi));
                                        }
                                        theme::context_menu(&row, |ui| {
                                            // ONE menu, shared with the inspector heading — the
                                            // two used to be separate copies and had drifted.
                                            asset_menu(
                                                ui,
                                                hash,
                                                &label,
                                                subject_of(kind, r),
                                                Some(Act::LoadRow(vi)),
                                                &mut actions,
                                            );
                                        });
                                    }
                                },
                            );
                            list_follow = (Some(sel), (list_out.state.clamped_offset().y, list_out.inner_rect.height()));
                            }
                            } // ── end Inspect navigator (asset browser) ──
                            Workbench::Mods => {
                                ui.label(theme::disp_text("Donor templates", theme::style_title(), theme::TX));
                                ui.weak("Pick ANY host template — vehicle, character, building or prop \
                                         — it becomes the conform donor whose container hosts the \
                                         injected geometry.");
                                ui.separator();
                                theme::scroll_vertical().auto_shrink([false, false]).show(ui, |ui| {
                                    if vehicle_inventory.is_empty() {
                                        ui.weak("(loading catalog…)");
                                    }
                                    for (class, rows) in &vehicle_inventory {
                                        egui::CollapsingHeader::new(theme::disp_text(
                                            format!("{class}  ({})", rows.len()),
                                            theme::style_title(),
                                            theme::DIM,
                                        ))
                                        .default_open(*class == "helicopter")
                                        .show(ui, |ui| {
                                            for (hash, label) in rows {
                                                let on = preview.as_ref().is_some_and(|p| p.hash == *hash);
                                                if ui.selectable_label(on, label).clicked() {
                                                    actions.push(Act::LoadModelHash(*hash, label.clone()));
                                                }
                                            }
                                        });
                                    }
                                });
                            }
                            Workbench::Skeleton => {
                                // The twin-tree view needs BOTH a target skeleton AND an imported
                                // (retargeted) source. Gating only on the target left a dead state:
                                // enter Rig with a target set but no mesh imported and the inner
                                // `if let` on `retarget` failed with no `else`, so the whole navigator
                                // rendered NOTHING — the panel looked like it vanished. Require the
                                // import here, so every other state falls through to the picker branch
                                // below (which shows "no rigged import loaded" + the target list).
                                let have_target = retarget_target.is_some();
                                // TWIN-TREE view once a target skeleton is chosen: donor (Mercs2) on top,
                                // imported (foreign) on the bottom. Hovering any bone highlights it (and the
                                // mesh it drives) in the viewer. The picker returns via "change target".
                                if have_target && !show_target_picker && retarget.is_some() {
                                    if let (Some(r), Some((_, tl))) = (&retarget, &retarget_target) {
                                        ui.horizontal(|ui| {
                                            ui.label(theme::disp_text("Skeletons", theme::style_title(), theme::TX));
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                if ui.small_button("change target").clicked() {
                                                    show_target_picker = true;
                                                }
                                            });
                                        });
                                        ui.weak(format!(
                                            "hover a bone to locate it · {} / {} mapped",
                                            r.mapped_count(),
                                            r.source_bones.len()
                                        ));
                                        ui.separator();
                                        // Split the height between the two trees.
                                        let half = (ui.available_height() - 30.0) * 0.5;
                                        theme::eyebrow(ui, &format!("Donor \u{2014} {tl}"));
                                        theme::scroll_vertical().id_salt("donor_tree").max_height(half).auto_shrink([false, false]).show(ui, |ui| {
                                            if let Some(h) = bone_tree(ui, &r.target_bones, &r.target_parents, "donor") {
                                                hover_skel = Some((h, false)); // false = donor/target tree
                                            }
                                        });
                                        ui.separator();
                                        theme::eyebrow(ui, &format!("Imported \u{2014} {}", r.convention.label()));
                                        theme::scroll_vertical().id_salt("import_tree").auto_shrink([false, false]).show(ui, |ui| {
                                            if let Some(h) = bone_tree(ui, &r.source_bones, &r.source_parents, "imported") {
                                                hover_skel = Some((h, true)); // true = imported/source tree
                                            }
                                        });
                                    }
                                } else {
                                    ui.label(theme::disp_text("Skeleton source", theme::style_title(), theme::TX));
                                    ui.separator();
                                    match &retarget {
                                        Some(r) => {
                                            ui.horizontal(|ui| {
                                                ui.label("source:");
                                                ui.colored_label(theme::BRASS, r.convention.label());
                                            });
                                            ui.weak(format!("{} source bones", r.source_bones.len()));
                                        }
                                        None => {
                                            ui.weak("no rigged import loaded");
                                        }
                                    }
                                    ui.separator();
                                    theme::eyebrow(ui, "Target skeleton");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut filter)
                                            .hint_text("filter characters…")
                                            .margin(theme::TEXT_EDIT_MARGIN)
                                            .desired_width(f32::INFINITY),
                                    );
                                    let f = filter.to_ascii_lowercase();
                                    theme::scroll_vertical().auto_shrink([false, false]).show(ui, |ui| {
                                        for r in index.models().iter() {
                                            let label = r.label();
                                            let ll = label.to_ascii_lowercase();
                                            let humanoid = ll.contains("hum") || ll.contains("merc")
                                                || ll.contains("char") || ll.contains("ped") || ll.contains("bip");
                                            if !humanoid || (!f.is_empty() && !ll.contains(&f)) {
                                                continue;
                                            }
                                            let on = retarget_target.as_ref().is_some_and(|(h, l)| *h == r.hash && *l == label);
                                            if ui.selectable_label(on, label.clone()).clicked() {
                                                show_target_picker = false;
                                                actions.push(Act::RetargetSetTarget(r.hash, label.clone()));
                                            }
                                        }
                                    });
                                }
                            }
                            // ── DOMAIN: a curated lens over the catalog. The navigator is the only
                            // domain-specific surface; the viewport, inspector and verbs are Inspect's,
                            // so picking a model here shows it there exactly as browsing Inspect would.
                            Workbench::Domain(crate::domain::Domain::Missions) => {
                                // The Missions rail opens the Blueprint-style node editor rather
                                // than the generic script-list lens — the follow-up to this file
                                // keeps that lens one click away in the picker inside the editor.
                                missions_acts.extend(crate::missions::navigator(ui, &missions_panel, &debugger));
                            }
                            // Driving lists vehicles by class and reads the loaded one's systems.
                            Workbench::Domain(crate::domain::Domain::Driving) => {
                                driving_page.ensure(&mut w, &index);
                                if let Some(crate::drivingpage::Host::Rotors(on)) = driving_page.show_model(preview.as_ref().map(|p| (p.hash, &p.hier_nodes[..])), &index) {
                                    actions.push(Act::RotorInput(if on { 1.0 } else { 0.0 }));
                                }
                                // The rotors have one state, which Inspect's section sets too.
                                if let Some(p) = &preview {
                                    driving_page.rotors = p.rotor_input > 0.0;
                                }
                                driving_acts.extend(crate::drivingpage::navigator(ui, &driving_page, &index, preview.as_ref().map(|p| p.hash)));
                            }
                            Workbench::Domain(d) => {
                                ui.label(theme::disp_text(d.label().to_uppercase(), theme::style_title(), theme::TX));
                                ui.add_space(4.0);
                                ui.label(egui::RichText::new(d.blurb()).small().color(theme::FAINT));
                                ui.add_space(9.0);
                                if d.browses_models() {
                                    // The lens-filtered model list, grouped by the Library's own
                                    // category so a domain view and the Library never disagree.
                                    let mut rows: Vec<&crate::index::AssetRow> =
                                        index.models().iter().filter(|r| d.model_lens(r)).collect();
                                    rows.sort_by(|a, b| {
                                        crate::index::category_order(a.category())
                                            .cmp(&crate::index::category_order(b.category()))
                                            .then_with(|| a.label().cmp(&b.label()))
                                    });
                                    ui.label(theme::disp_text(
                                        format!("{} model(s)", rows.len()),
                                        theme::style_eyebrow(),
                                        theme::FAINT,
                                    ));
                                    ui.add_space(4.0);
                                    theme::scroll_vertical().auto_shrink([false, false]).show(ui, |ui| {
                                        let mut last_cat = "";
                                        for r in rows {
                                            let cat = r.category();
                                            if cat != last_cat {
                                                ui.add_space(4.0);
                                                theme::eyebrow(ui, cat);
                                                last_cat = cat;
                                            }
                                            let sel_now = preview.as_ref().is_some_and(|p| {
                                                let shown = p.kit.as_ref().and_then(|(_, s)| s.as_ref());
                                                r.is(p.hash, shown.map(|(t, _)| t.as_str()))
                                            });
                                            let resp = theme::row_chip(
                                                ui,
                                                if sel_now { theme::BRASS_SOFT } else { egui::Color32::TRANSPARENT },
                                                theme::LINE,
                                                |ui| {
                                                    ui.label(egui::RichText::new(r.label()).small()
                                                        .color(if sel_now { theme::BRASS } else { theme::TX }));
                                                },
                                            );
                                            if resp.clicked() {
                                                actions.push(Act::LoadModelHash(r.hash, r.label()));
                                            }
                                            // Route an asset into a Shipment or a bench — the same menu
                                            // the Library uses, so the two cannot drift.
                                            theme::context_menu(&resp, |ui| {
                                                asset_menu(ui, r.hash, &r.label(), subject_of(Kind::Model, r), None, &mut actions);
                                            });
                                        }
                                    });
                                } else {
                                    // Missions / Systems: not model rows, but NOT empty either — each
                                    // browses the real base-game content it governs.
                                    // Reserve a footer for the always-present "Add to this domain" row.
                                    let list_h = (ui.available_height() - 52.0).max(80.0);
                                    if d.browses_scripts() {
                                        // Missions / Systems: the decompiled Lua that governs this
                                        // domain, keyed off the governing needles. Click to read; right-
                                        // click to patch it (patch_lua seeded with the script name).
                                        let mut hits: Vec<&(String, String, String)> =
                                            lua_corpus.iter().filter(|(p, _, _)| d.script_lens(p)).collect();
                                        hits.sort_by(|a, b| a.0.cmp(&b.0));
                                        ui.label(theme::disp_text(format!("{} script(s)", hits.len()), theme::style_eyebrow(), theme::FAINT));
                                        ui.add_space(3.0);
                                        theme::scroll_vertical().max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                                            for (path, _, _) in hits {
                                                let stem = path.rsplit(['/', '\\']).next().unwrap_or(path).trim_end_matches(".lua").to_string();
                                                let resp = theme::row_chip(ui, egui::Color32::TRANSPARENT, theme::LINE, |ui| {
                                                    ui.label(egui::RichText::new(&stem).monospace().color(theme::TX));
                                                });
                                                if resp.clicked() {
                                                    actions.push(Act::LuaOpen(path.clone()));
                                                }
                                                let stem2 = stem.clone();
                                                let kinds = d.kinds();
                                                theme::context_menu(&resp, |ui| {
                                                    ui.label(theme::disp_text(stem2.to_uppercase(), theme::style_eyebrow(), theme::BRASS));
                                                    ui.separator();
                                                    if ui.button("Open in Lua viewer").clicked() {
                                                        actions.push(Act::LuaOpen(path.clone()));
                                                        ui.close();
                                                    }
                                                    ui.menu_button("New Depot item from this", |ui| {
                                                        for kind in kinds {
                                                            if ui.button(*kind).clicked() {
                                                                actions.push(Act::NewDepotItem(kind, 0, stem2.clone()));
                                                                ui.close();
                                                            }
                                                        }
                                                    });
                                                });
                                            }
                                        });
                                    }

                                    // Always-present footer: the kinds this domain writes, one click to
                                    // scaffold. The visible twin of the background right-click above.
                                    ui.add_space(6.0);
                                    theme::eyebrow(ui, "New Depot item in this domain");
                                    ui.horizontal_wrapped(|ui| {
                                        for kind in d.kinds() {
                                            if ui.small_button(*kind).clicked() {
                                                actions.push(Act::NewDepotItem(kind, 0, String::new()));
                                            }
                                        }
                                    });
                                }
                            }
                            // ── SETTINGS: the sections, the two path chains badged red when they
                            // have no answer and CHECK when a set source below the one in use is
                            // broken. ──
                            Workbench::Settings => {
                                let game_badge = crate::settingspage::badge(
                                    &game_chain,
                                    matches!(boot_fail, Some((Which::Game, _))),
                                    false,
                                );
                                let data_badge = crate::settingspage::badge(
                                    &data_chain,
                                    matches!(boot_fail, Some((Which::Data, _))),
                                    true,
                                );
                                if let Some(s) = crate::settingspage::navigator(ui, settings_section, game_badge, data_badge) {
                                    settings_section = s;
                                }
                            }
                          } // ── end match wb (navigator) ──
                        });
                        }
                        // ── INSPECTOR (right): the current workbench's detail cards. ──
                        // ── INSPECTOR (right). NOT registered on Settings: that page has a
                        // navigator and a centre and nothing a detail panel would hold, and an
                        // empty registered panel reads as something that failed to load rather
                        // than something that was never meant to be there.
                        if eff == Workbench::Live {
                            live_acts.extend(crate::live::right(root, &mut live_page, &index.names));
                        } else if eff != Workbench::Settings {
                          crate::gui::held_side_panel(
                            root,
                            crate::gui::Side::Right,
                            "inspector",
                            egui::Rangef::new(300.0, 480.0),
                            &mut inspector_width,
                            egui::Frame::side_top_panel(&ctx.global_style())
                                .inner_margin(egui::Margin { left: 13, right: 12, top: 12, bottom: 0 }),
                            |ui| {
                            let mut scroll = theme::scroll_vertical().auto_shrink([false, false]);
                            if let Some(y) = inspector_scroll {
                                scroll = scroll.vertical_scroll_offset(y);
                            }
                            scroll.show(ui, |ui| {
                              if eff == Workbench::Quartermaster {
                                  qm_acts.extend(crate::quartermaster::inspector(ui, &qm, &qm_stack, true));
                              }
                              if eff == Workbench::Saves {
                                  saves_acts.extend(crate::saves::inspector(ui, &saves));
                              }
                              if eff == Workbench::Depot {
                                  depot_acts.extend(crate::depotpage::inspector(ui, &depot_page, crate::kindform::Sources { index: Some(&index), corpus: &lua_corpus, names: qm_names.as_ref(), levels: &levels }));
                              }
                              // The Missions editor owns the right pane entirely — the generic
                              // Inspect-style preview panel would compete with the node details.
                              let is_missions_bench = eff == Workbench::Domain(crate::domain::Domain::Missions);
                              if is_missions_bench {
                                  missions_acts.extend(crate::missions::inspector(ui, &missions_panel));
                              }
                              // The Audio tab's right pane is the clip and the export.
                              let audio_tab = eff == Workbench::Inspect && kind == Kind::Audio;
                              if audio_tab {
                                  audio_acts.extend(crate::audiopage::inspector(ui, &audio_page));
                              }
                              // Driving: the open system's cards come before the model's own sections.
                              if eff == Workbench::Domain(crate::domain::Domain::Driving) {
                                  let row = preview.as_ref().and_then(|p| index.models().iter().find(|r| r.hash == p.hash));
                                  driving_acts.extend(crate::drivingpage::inspector(ui, &driving_page, row));
                              }
                              // The Anims tab: the hero clips play on, and the clip chosen. The hero's
                              // own model cards follow, as for any loaded model.
                              if eff == Workbench::Inspect && kind == Kind::Animation {
                                  theme::card(ui, "Hero", hero.as_ref().map(|h| h.label.as_str()), |ui| {
                                      match &hero {
                                          None => {
                                              ui.weak("No hero \u{2014} pick the model clips play on.");
                                          }
                                          Some(h) => {
                                              ui.label(egui::RichText::new(&h.label).color(theme::TX));
                                              ui.label(egui::RichText::new(format!("0x{:08X} \u{b7} kept across tabs and launches", h.hash)).small().color(theme::DIM));
                                          }
                                      }
                                      let pick = if hero.is_some() { "Change\u{2026}" } else { "Pick\u{2026}" };
                                      if ui.button(pick).clicked() {
                                          actions.push(Act::HeroPick);
                                      }
                                  });
                                  if let Some((clip, label)) = &anim_clip {
                                      match clip_infos.get(clip) {
                                          // A material animation: every track's curve, sampled as the
                                          // retail sampler does, against one playhead.
                                          Some(Ok(ClipInfo { material: Some(m), block, wad, .. })) => {
                                              let name = |h: u32| index.names.get(&h).cloned().unwrap_or_else(|| format!("0x{h:08X}"));
                                              theme::card(ui, "Material animation", Some(&format!("0x{clip:08X}")), |ui| {
                                                  ui.label(egui::RichText::new(label).color(theme::TX));
                                                  theme::kv(ui, "groups \u{b7} tracks", egui::RichText::new(format!("{} \u{b7} {}", m.groups.len(), m.track_count())));
                                                  let (lo, hi) = m.time_span();
                                                  theme::kv(ui, "key times", egui::RichText::new(format!("{lo} \u{2013} {hi}")));
                                                  theme::kv(ui, "MANM f32 @8", egui::RichText::new(format!("{:.5}", m.header_f32())));
                                                  ui.label(
                                                      egui::RichText::new("key-time unit not established: the playhead is in key units")
                                                          .small()
                                                          .color(theme::DIM),
                                                  );
                                                  theme::kv(ui, "read from", egui::RichText::new(format!("{wad} \u{b7} block {block}")));
                                                  theme::scrub(
                                                      ui,
                                                      (ui.available_width() - 80.0).max(60.0),
                                                      egui::Slider::new(&mut manm_t, lo as f32..=hi.max(lo + 1) as f32).text("at"),
                                                  );
                                                  for g in &m.groups {
                                                      ui.add_space(6.0);
                                                      theme::eyebrow(ui, &format!("group {}", name(g.hash)));
                                                      for t in &g.tracks {
                                                          theme::kv(ui, &name(t.property), egui::RichText::new(format!("{:.4}", t.sample(manm_t))));
                                                          ui.label(
                                                              egui::RichText::new(format!("{} keys \u{b7} \u{f7} {}", t.keys.len(), t.divisor))
                                                                  .small()
                                                                  .color(theme::DIM),
                                                          );
                                                          if let Some(x) = theme::curve(ui, 28.0, lo as f32, hi.max(lo + 1) as f32, manm_t, |x| t.sample(x)) {
                                                              manm_t = x;
                                                          }
                                                      }
                                                  }
                                              });
                                          }
                                          Some(Ok(i)) => {
                                              theme::card(ui, "Clip", Some(&format!("0x{clip:08X}")), |ui| {
                                                  ui.label(egui::RichText::new(label).color(theme::TX));
                                                  theme::kv(ui, "stored as", egui::RichText::new(if i.decoded { i.codec.to_string() } else { format!("{} \u{b7} frames not decoded", i.codec) }));
                                                  theme::kv(ui, "length", egui::RichText::new(format!("{:.2} s \u{b7} {} frames", i.duration, i.frames)));
                                                  theme::kv(ui, "tracks", egui::RichText::new(i.bones.len().to_string()));
                                                  theme::kv(ui, "read from", egui::RichText::new(format!("{} \u{b7} block {}", i.wad, i.block)));
                                                  // On the hero: how many of its bones the clip drives,
                                                  // and the bones it names that the hero lacks.
                                                  if let (Some(h), Some(p)) = (&hero, &preview) {
                                                      if p.hash == h.hash {
                                                          let missing: Vec<u32> = i.bones.iter().copied().filter(|b| !p.hier.contains(b)).collect();
                                                          theme::kv(ui, "bound on the hero", egui::RichText::new(format!("{}/{}", i.bones.len() - missing.len(), i.bones.len())));
                                                          if !missing.is_empty() {
                                                              let names: Vec<String> = missing
                                                                  .iter()
                                                                  .map(|b| index.names.get(b).cloned().unwrap_or_else(|| format!("0x{b:08X}")))
                                                                  .collect();
                                                              ui.label(egui::RichText::new(format!("not on the hero: {}", names.join(", "))).small().color(theme::DIM));
                                                          }
                                                      }
                                                  }
                                              });
                                          }
                                          Some(Err(e)) => {
                                              theme::card(ui, "Clip", Some(&format!("0x{clip:08X}")), |ui| {
                                                  ui.label(egui::RichText::new(label).color(theme::TX));
                                                  ui.label(egui::RichText::new(e).color(theme::BAD));
                                              });
                                          }
                                          None => {}
                                      }
                                  }
                              }
                              // The Text tab with a string table or a font open.
                              let text_tab = eff == Workbench::Inspect
                                  && kind == Kind::Text
                                  && (text_page.table.is_some() || text_page.font.is_some());
                              if text_tab {
                                  if text_page.font.is_some() {
                                      text_acts.extend(crate::textpage::font_inspector(ui, &text_page));
                                  } else {
                                      text_acts.extend(crate::textpage::inspector(ui, &text_page));
                                  }
                              }
                              // The Level page's open layer, and on the map its place, grids and fullest cells.
                              if eff == Workbench::Level {
                                  let on_map = level_page.map_ui.mode.flat() && level_page.board == crate::levelpage::Board::World;
                                  match &mut layer_view {
                                      Some(_) if level_page.board != crate::levelpage::Board::World => {}
                                      Some(v) => {
                                          let hash = v.hash;
                                          let head = |ui: &mut egui::Ui| crate::levelpage::tags(ui, &level_page, hash);
                                          let sources = crate::kindform::Sources { index: Some(&index), corpus: &lua_corpus, names: qm_names.as_ref(), levels: &levels };
                                          if !layer_beside.is_empty() {
                                              theme::card(ui, "Shown beside", Some(&layer_beside.len().to_string()), |ui| {
                                                  ui.label(egui::RichText::new("In the same view; a click on one of their entities opens that layer").small().color(theme::DIM));
                                                  for b in &layer_beside {
                                                      ui.horizontal(|ui| {
                                                          if ui.small_button("\u{d7}").on_hover_text("Take it out of the view").clicked() {
                                                              level_acts.push(crate::levelpage::LevelAct::CloseBeside(b.hash));
                                                          }
                                                          let (done, all) = b.progress();
                                                          let note = if done < all { format!("{}  {done} / {all}", b.label) } else { format!("{}  {}", b.label, b.entities.len()) };
                                                          ui.add(egui::Label::new(egui::RichText::new(note).color(theme::TX)).truncate());
                                                      });
                                                  }
                                              });
                                          }
                                          layer_acts.extend(crate::layerview::inspector(ui, v, &index, &sources, head));
                                          crate::levelpage::block_and_scripts(ui, &level_page, hash);
                                      }
                                      None if !on_map && level_page.board == crate::levelpage::Board::World => {
                                          ui.weak("No layer open — pick one in the list at left.");
                                      }
                                      None => {}
                                  }
                                  if level_page.board == crate::levelpage::Board::States {
                                      level_acts.extend(crate::levelstates::inspector(ui, &level_page, &mut level_states_ui));
                                  }
                                  if on_map {
                                      let i = level_page.map_inspector();
                                      let acts = crate::levelmap::inspector(ui, i.map, i.catalog, i.view, i.density, i.state);
                                      level_acts.extend(acts.into_iter().map(crate::levelpage::LevelAct::Map));
                                  }
                              }
                              // The VFX tab with an effect open.
                              let vfx_tab = eff == Workbench::Inspect && kind == Kind::Effect && vfx_view.is_some();
                              if vfx_tab {
                                  if let Some(v) = &vfx_view {
                                      if let (None, Some(a)) = (&vfx_atlas_tex, &vfx_atlas) {
                                          let (tw, th, rgba) = crate::texpng::decode_bc(a);
                                          let img = egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &rgba);
                                          vfx_atlas_tex = Some(ui.ctx().load_texture("vfx_atlas", img, egui::TextureOptions::LINEAR));
                                      }
                                      vfx_acts.extend(crate::vfxview::inspector(ui, v, &vfx_rects, vfx_atlas_tex.as_ref()));
                                  }
                              }
                              // The UI tab with a movie open.
                              let movie_tab = eff == Workbench::Inspect && kind == Kind::UiGfx && movie_view.is_some();
                              if movie_tab {
                                  if let Some(v) = &mut movie_view {
                                      movie_acts.extend(crate::movieview::inspector(ui, v, &index.names));
                                  }
                              }
                              if eff.inspect_like() && !is_missions_bench && !audio_tab && !text_tab && !vfx_tab && !movie_tab {
                                match &mut preview {
                                    None => {
                                        ui.weak("No model loaded — pick one in the browser at left.");
                                        // The active Lens: what it holds, and the contributions it
                                        // starts.
                                        if let (Workbench::Inspect, Kind::Model, Some(d)) = (eff, kind, lens) {
                                            ui.add_space(10.0);
                                            let n = index.models().iter().filter(|r| index.in_level(r) && in_lens(Some(d), r)).count();
                                            theme::section(ui, &format!("{} lens", d.label()), Some(&format!("{n} models")), true, |ui| {
                                                ui.label(egui::RichText::new(d.blurb()).small().color(theme::DIM));
                                                ui.add_space(8.0);
                                                theme::eyebrow(ui, "Start a contribution from here");
                                                ui.horizontal_wrapped(|ui| {
                                                    for k in d.kinds() {
                                                        let title = crate::quartermaster::kind_title(k);
                                                        if ui.button(title).on_hover_text(*k).clicked() {
                                                            actions.push(Act::NewDepotItem(*k, 0, String::new()));
                                                        }
                                                    }
                                                });
                                            });
                                        }
                                    }
                                    Some(p) => {
                                        // FaceFX opened from the FaceFX tab on this model comes first:
                                        // the take's transport and text, the set's anims (click plays
                                        // one from its start; a mark says which have a voice line) with
                                        // the curves that drive nothing, then the actor's poses (click
                                        // holds one).
                                        if let Some(f) = face.as_mut().filter(|f| f.model == p.hash) {
                                            if !f.card_shown {
                                                f.card_shown = true;
                                                ui.scroll_to_cursor(Some(egui::Align::TOP));
                                            }
                                            let badge = match &f.set {
                                                Some((l, s)) => format!("{l} · {} anims", s.group.anims.len()),
                                                None => format!("{} poses", f.rig.pose_names().count()),
                                            };
                                            let voiced = |take: &str| {
                                                voices.as_ref().map(|v| v.by_clip.contains_key(&mercs2_formats::hash::pandemic_hash_m2(take)))
                                            };
                                            theme::section(ui, "FaceFX", Some(&badge), true, |ui| {
                                                let end = f.length();
                                                if let (Some((_, s)), Some(i)) = (&f.set, f.anim) {
                                                    let a = &s.group.anims[i];
                                                    ui.horizontal(|ui| {
                                                        if ui.button(if p.playing && !f.stopped { "⏸" } else { "▶" }).clicked() {
                                                            actions.push(Act::PlayPause);
                                                        }
                                                        if ui.button("⏹").clicked() {
                                                            actions.push(Act::FaceStop);
                                                        }
                                                        if ui.selectable_label(face_repeat, "Repeat").clicked() {
                                                            face_repeat = !face_repeat;
                                                        }
                                                        ui.monospace(format!("{:>5.2} / {end:.2}s", f.time));
                                                    });
                                                    let scrub = theme::scrub(
                                                        ui,
                                                        ui.available_width(),
                                                        egui::Slider::new(&mut f.time, 0.0..=end).show_value(false),
                                                    );
                                                    // Scrubbing a stopped take holds the face there.
                                                    f.stopped &= !scrub.changed();
                                                    match &f.texts {
                                                        Ok(t) => match t.get(i).and_then(|t| t.as_deref()) {
                                                            Some(text) => {
                                                                ui.label(egui::RichText::new(text).color(theme::TX));
                                                            }
                                                            None => {
                                                                ui.label(egui::RichText::new(format!("{} has no text", a.name)).small().color(theme::FAINT));
                                                            }
                                                        },
                                                        Err(e) => {
                                                            ui.label(egui::RichText::new(e.as_str()).small().color(theme::BAD));
                                                        }
                                                    }
                                                    let (bound, unbound) = f.rig.bind(a).bound_and_unbound();
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(format!("{} curves drive the face", bound.len())).small().color(theme::TX),
                                                        )
                                                        .truncate(),
                                                    );
                                                    if !unbound.is_empty() {
                                                        ui.add(
                                                            egui::Label::new(
                                                                egui::RichText::new(format!("no node, drive nothing: {}", unbound.join(", ")))
                                                                    .small()
                                                                    .color(theme::FAINT),
                                                            )
                                                            .truncate(),
                                                        );
                                                    }
                                                }
                                                if let Some((_, s)) = &f.set {
                                                    theme::scroll_vertical().max_height(260.0).id_salt("facefx_anims").show(ui, |ui| {
                                                        for (i, a) in s.group.anims.iter().enumerate() {
                                                            let mark = match voiced(&a.name) {
                                                                Some(true) => "♪ ",
                                                                Some(false) => "silent · ",
                                                                None => "",
                                                            };
                                                            let row = format!("{mark}{}  {:.2}s", a.name, a.bounds().1);
                                                            let text = f.texts.as_ref().ok().and_then(|t| t.get(i)).and_then(|t| t.as_deref());
                                                            let mut r = ui.add(egui::Button::selectable(f.anim == Some(i), row));
                                                            if let Some(text) = text {
                                                                ui.add(egui::Label::new(egui::RichText::new(text).small().color(theme::FAINT)).truncate());
                                                                r = r.on_hover_text(text);
                                                            }
                                                            if r.clicked() {
                                                                actions.push(Act::FaceAnim(i));
                                                            }
                                                        }
                                                    });
                                                }
                                                ui.label(egui::RichText::new("Poses").small().color(theme::TX));
                                                theme::scroll_vertical().max_height(200.0).id_salt("facefx_poses").show(ui, |ui| {
                                                    for n in f.rig.pose_names() {
                                                        let held = f.hold.as_deref() == Some(n);
                                                        if ui.add(egui::Button::selectable(held, n)).clicked() {
                                                            actions.push(Act::FaceHold((!held).then(|| n.to_string())));
                                                        }
                                                    }
                                                });
                                            });
                                        }
                                        let (phash, plabel) = (p.hash, p.label.clone());
                                        let head = ui.add(
                                            egui::Label::new(theme::disp_text(
                                                plabel.to_uppercase(),
                                                egui::TextStyle::Heading,
                                                theme::TX,
                                            ))
                                            .sense(egui::Sense::click()),
                                        );
                                        ui.label(
                                            egui::RichText::new(format!("0x{:08X}", p.hash))
                                                .monospace()
                                                .color(theme::DIM),
                                        );
                                        ui.add_space(8.0);
                                        theme::context_menu(&head, |ui| {
                                            // The SAME menu as the browser row. These were two
                                            // copies: this one offered only OBJ export, and neither
                                            // had been revisited since before Shipments existed.
                                            asset_menu(ui, phash, &plabel, model_subject(&index, phash, &plabel), None, &mut actions);
                                        });
                                        theme::section(ui, "Info", None, true, |ui| {
                                                theme::kv(ui, "verts / tris", egui::RichText::new(format!("{} / {}", p.verts, p.tris)));
                                                theme::kv(ui, "draw groups", egui::RichText::new(format!("{} · {} hidden", p.draws.len(), p.hidden.len())));
                                                theme::kv(ui, "bones", egui::RichText::new(p.rig.len().to_string()));
                                                theme::kv(ui, "textures", egui::RichText::new(p.tex_hashes.len().to_string()));
                                                theme::kv(ui, "radius", egui::RichText::new(format!("{:.2} m", p.radius)));
                                                ui.add_space(4.0);
                                                if ui.button("View textures").clicked() {
                                                    actions.push(Act::TexOfPreview);
                                                }
                                                // Loadout/weapon compatibility for the selected
                                                // clip: every equipment key the AnimationLookup
                                                // keys this clip's Handles by — ✔ when that
                                                // loadout resolves to THIS clip, ✖ when it picks
                                                // a different one. Real table rows, nothing
                                                // inferred.
                                                if let (Some(ci), Some(sel), Some(cs)) = (
                                                    p.cur_clip,
                                                    anim_sel.as_ref(),
                                                    p.character_set.as_deref(),
                                                ) {
                                                    let e = &p.clip_catalog[ci];
                                                    const NONE: u32 =
                                                        mercs2_formats::anim_select::NONE_SENTINEL;
                                                    let mut order: Vec<String> = Vec::new();
                                                    let mut compat: HashMap<String, bool> =
                                                        HashMap::new();
                                                    let character =
                                                        AnimSelector::character_name(cs);
                                                    for &h in &e.handles {
                                                        for lc in sel.lookup_context(h, character) {
                                                            let mut parts: Vec<String> = Vec::new();
                                                            for v in [
                                                                lc.primary_equipment_class,
                                                                lc.primary_equipment_name,
                                                                lc.in_use_equipment_class,
                                                                lc.in_use_equipment_name,
                                                            ] {
                                                                if v != NONE {
                                                                    parts.push(anim_val(&index, v));
                                                                }
                                                            }
                                                            let label = if parts.is_empty() {
                                                                "any (default row)".to_string()
                                                            } else {
                                                                parts.join(" / ")
                                                            };
                                                            let ok = lc.clip == e.hash;
                                                            match compat.get_mut(&label) {
                                                                Some(x) => *x |= ok,
                                                                None => {
                                                                    order.push(label.clone());
                                                                    compat.insert(label, ok);
                                                                }
                                                            }
                                                        }
                                                    }
                                                    if !order.is_empty() {
                                                        ui.separator();
                                                        ui.weak(format!(
                                                            "Loadout compatibility — clip 0x{:08X}",
                                                            e.hash
                                                        ))
                                                        .on_hover_text(
                                                            "AnimationLookup rows for this clip's \
                                                             ActionTable Handles: ✔ = that \
                                                             loadout resolves to this clip, ✖ = \
                                                             it picks a different clip.",
                                                        );
                                                        egui::Grid::new("clip_compat")
                                                            .num_columns(2)
                                                            .striped(true)
                                                            .show(ui, |ui| {
                                                                for label in &order {
                                                                    ui.label(label.as_str());
                                                                    if compat[label] {
                                                                        ui.colored_label(
                                                                            egui::Color32::from_rgb(
                                                                                0x7C, 0xC8, 0x4B,
                                                                            ),
                                                                            "✔",
                                                                        );
                                                                    } else {
                                                                        ui.colored_label(
                                                                            egui::Color32::from_rgb(
                                                                                0xD0, 0x60, 0x50,
                                                                            ),
                                                                            "✖",
                                                                        );
                                                                    }
                                                                    ui.end_row();
                                                                }
                                                            });
                                                    }
                                                }
                                            });
                                        // LOD — driven by the model's REAL tier masks, not invented
                                        // "rungs". A mesh's mask comes from SEGM[INDX[group]]; several
                                        // meshes usually share one mask. We show the masks the model
                                        // actually carries (with how many meshes each covers) and let
                                        // you drive `view_state` bit by bit, so every click maps to a
                                        // visible change. (The old rung/window chips were built on
                                        // masks we were reading from the WRONG records.)
                                        {
                                            use std::collections::BTreeMap;
                                            let mut by_mask: BTreeMap<u8, usize> = BTreeMap::new();
                                            for d in &p.draws {
                                                *by_mask.entry(d.lod_mask).or_default() += 1;
                                            }
                                            let drawn_at = |vs: u8| -> usize {
                                                p.draws
                                                    .iter()
                                                    .filter(|d| (vs & d.lod_mask) != 0)
                                                    .count()
                                            };
                                            let lod_badge = format!(
                                                "view_state 0x{:02X} · {}/{}",
                                                p.tier,
                                                drawn_at(p.tier),
                                                p.draws.len()
                                            );
                                            theme::section(ui, "LOD", Some(&lod_badge), true, |ui| {
                                                ui.horizontal(|ui| {
                                                    for b in 0..8u8 {
                                                        let bit = 1u8 << b;
                                                        // Chip labels are LOD levels L1..L8 (mercs1
                                                        // `GetLOD`: name digit d sets bit d-1; bit 0 =
                                                        // nearest). Toggling drives `view_state`.
                                                        if theme::bit_chip(ui, &format!("{}", b + 1), (p.tier & bit) != 0) {
                                                            actions.push(Act::Tier(p.tier ^ bit));
                                                        }
                                                    }
                                                });
                                                ui.add_space(6.0);
                                                theme::eyebrow(ui, "LOD tiers this model carries");
                                                ui.add_space(2.0);
                                                ui.weak("grouped by behaviour · bit 0 = nearest, higher = farther");
                                                ui.add_space(6.0);
                                                // Behaviour of a tier mask, read from its extremes vs the
                                                // model's tier span (research: masks partition the LOD chain
                                                // — resident=far, finer=near, 0x7F=always; see
                                                // docs/modernization/vehicle_model_spec.md §3).
                                                let union = by_mask.keys().fold(0u8, |a, &m| a | m);
                                                let umax = 7u32.saturating_sub(union.leading_zeros());
                                                let behaviour = |mask: u8| -> (u8, &'static str, &'static str) {
                                                    let near = mask & 1 != 0;
                                                    let far = (mask & (1u8 << umax)) != 0;
                                                    match (near, far) {
                                                        (true, true) => (3, "All distances", "drawn at every distance — caps / trim / structural"),
                                                        (true, false) => (0, "Close-up", "high detail — culls with distance"),
                                                        (false, true) => (2, "Distant", "low-detail far proxy — absent up close"),
                                                        (false, false) => (1, "Mid-range", "a middle distance band"),
                                                    }
                                                };
                                                let mut rows: Vec<(u8, u8, usize)> = by_mask
                                                    .iter()
                                                    .map(|(&m, &n)| (behaviour(m).0, m, n))
                                                    .collect();
                                                rows.sort_by_key(|&(r, m, _)| (r, m.trailing_zeros(), m));
                                                let mut cur_rank: Option<u8> = None;
                                                for (_rank, mask, n) in rows {
                                                    let (rank, label, hint) = behaviour(mask);
                                                    if cur_rank != Some(rank) {
                                                        if cur_rank.is_some() {
                                                            ui.add_space(6.0);
                                                        }
                                                        cur_rank = Some(rank);
                                                        ui.horizontal(|ui| {
                                                            ui.label(theme::disp_text(label.to_uppercase(), theme::style_eyebrow(), theme::BRASS));
                                                            ui.label(egui::RichText::new(hint).small().color(theme::FAINT));
                                                        });
                                                        ui.add_space(4.0);
                                                    }
                                                    let hit = (p.tier & mask) != 0;
                                                    // Passing tiers = green (border + tint + ✔);
                                                    // filtered = neutral + faint ✖. Whole chip clicks.
                                                    let (fill, border) = if hit {
                                                        (theme::GOOD_SOFT, theme::GOOD_DK)
                                                    } else {
                                                        (theme::G0, theme::LINE)
                                                    };
                                                    let r = egui::Frame::NONE
                                                        .fill(fill)
                                                        .corner_radius(egui::CornerRadius::same(5))
                                                        .inner_margin(egui::Margin::symmetric(9, 5))
                                                        .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::new(1.0, border), 0.0)
                                                        .outer_margin(egui::Margin { bottom: 5, ..Default::default() })
                                                        .show(ui, |ui| {
                                                            ui.horizontal(|ui| {
                                                                ui.set_width(ui.available_width());
                                                                ui.label(
                                                                    egui::RichText::new(lod_levels(mask))
                                                                        .monospace()
                                                                        .color(if hit { theme::TX } else { theme::DIM }),
                                                                );
                                                                ui.add_space(4.0);
                                                                ui.label(
                                                                    egui::RichText::new(format!("0x{mask:02X}"))
                                                                        .monospace()
                                                                        .color(theme::FAINT),
                                                                );
                                                                ui.add_space(8.0);
                                                                ui.label(
                                                                    egui::RichText::new(format!(
                                                                        "{n} mesh{}",
                                                                        if n == 1 { "" } else { "es" }
                                                                    )).small()
                                                                    .color(theme::DIM),
                                                                );
                                                                ui.with_layout(
                                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                                    |ui| {
                                                                        if hit {
                                                                            ui.label(egui::RichText::new("✔ passes").small().color(theme::GOOD));
                                                                        } else {
                                                                            ui.label(egui::RichText::new("✖ filtered").small().color(theme::FAINT));
                                                                        }
                                                                    },
                                                                );
                                                            });
                                                        });
                                                    if r.response
                                                        .interact(egui::Sense::click())
                                                        .on_hover_text("click to set view_state to exactly this tier mask")
                                                        .clicked()
                                                    {
                                                        actions.push(Act::Tier(mask));
                                                    }
                                                }
                                                ui.add_space(2.0);
                                                ui.weak(
                                                    "LOD is one axis; destruction (below) is the other. A mesh draws only if BOTH pass.",
                                                );
                                            });
                                        }
                                        // Character kit — every outfit the game can give each world
                                        // template that wears this kit (`mercs2_formats::mixr`: the
                                        // exe's per-profile enumeration). Which one a spawn shows is
                                        // the game's pick. An outfit is one pick per slot (the
                                        // exclusion classes the enumerator branches on, by pivot), so
                                        // each slot is a dropdown of its parts, named by what they show; a
                                        // pick moves to the listed outfit that keeps the most of the
                                        // other slots. The arrows step through the exe's list.
                                        if let Some((kit, shown)) = &p.kit {
                                            let k_badge = format!(
                                                "{} templates · {} parts",
                                                kit.templates.len(),
                                                kit.mixr.parts.len()
                                            );
                                            theme::section(ui, "Character kit", Some(&k_badge), true, |ui| {
                                                let parts = match &p.kit_parts {
                                                    Ok(parts) => parts,
                                                    Err(e) => {
                                                        ui.colored_label(theme::BAD, format!("parts unreadable: {e}"));
                                                        return;
                                                    }
                                                };
                                                for t in &kit.templates {
                                                    let name = t.label();
                                                    let picks = match kit.mixr.template_picks(t) {
                                                        Ok((_, picks)) if !picks.is_empty() => picks,
                                                        Ok(_) => {
                                                            theme::eyebrow(ui, &name);
                                                            ui.weak("no outfits: its profile allows no part");
                                                            ui.add_space(6.0);
                                                            continue;
                                                        }
                                                        Err(e) => {
                                                            theme::eyebrow(ui, &name);
                                                            ui.weak(e);
                                                            ui.add_space(6.0);
                                                            continue;
                                                        }
                                                    };
                                                    let n = picks.len();
                                                    let cur = shown.as_ref().filter(|(s, _)| *s == name).map(|(_, k)| *k);
                                                    // Template name, then (right) the outfit number and the arrows.
                                                    ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                        if ui.small_button("⏵").on_hover_text("next outfit").clicked() {
                                                            actions.push(Act::Outfit(name.clone(), cur.map_or(0, |k| (k + 1) % n)));
                                                        }
                                                        let at = cur.map_or_else(|| "—".to_string(), |k| (k + 1).to_string());
                                                        ui.label(theme::disp_text(&format!("{at} / {n}"), theme::style_mono_body(), theme::DIM));
                                                        if ui.small_button("⏴").on_hover_text("previous outfit").clicked() {
                                                            actions.push(Act::Outfit(name.clone(), cur.map_or(n - 1, |k| (k + n - 1) % n)));
                                                        }
                                                        ui.allocate_ui_with_layout(
                                                            egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                                                            egui::Layout::left_to_right(egui::Align::Center),
                                                            |ui| {
                                                                ui.set_min_width(ui.available_width());
                                                                ui.add(egui::Label::new(theme::disp_text(&name, theme::style_eyebrow(), theme::TX)).truncate());
                                                            },
                                                        );
                                                    }));
                                                    use mercs2_formats::mixr::{pick_in, Pick};
                                                    let from: &[Pick] = cur.map_or(&[], |k| &picks[k]);
                                                    let slots = mercs2_formats::mixr::slots(&picks);
                                                    for (n_slot, s) in slots.iter().enumerate() {
                                                        let options = s;
                                                        // An outfit whose branch never reached this class picks nothing from it.
                                                        let can_skip = picks.iter().any(|o| pick_in(o, s).is_none());
                                                        let label = |part: Option<usize>| match part {
                                                            Some(i) => parts[i].short.clone(),
                                                            None => "none".to_string(),
                                                        };
                                                        let picked: Option<Option<usize>> = cur.map(|k| pick_in(&picks[k], s));
                                                        ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                            let combo_w = (ui.available_width() * 0.75).floor().max(110.0);
                                                            let shown_text = picked.map_or_else(|| "—".to_string(), label);
                                                            // `truncate` fits the combo to the width it is given, so give it only its column.
                                                            let column = egui::vec2(combo_w, ui.spacing().interact_size.y);
                                                            let combo = ui
                                                                .allocate_ui_with_layout(column, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                                    egui::ComboBox::from_id_salt(("kit_slot", &name, n_slot))
                                                                        .selected_text(egui::RichText::new(shown_text).monospace().color(theme::TX))
                                                                        .width(combo_w)
                                                                        .truncate()
                                                                        .show_ui(ui, |ui| {
                                                                            let choices = options.iter().map(|&i| Some(i)).chain(can_skip.then_some(None));
                                                                            for part in choices {
                                                                                let on = picked == Some(part);
                                                                                let item = ui.selectable_label(on, egui::RichText::new(label(part)).monospace());
                                                                                let item = match part {
                                                                                    Some(i) => item.on_hover_text(&parts[i].full),
                                                                                    None => item,
                                                                                };
                                                                                if item.clicked() {
                                                                                    let k = mercs2_formats::mixr::nearest_pick(&picks, &slots, from, s, part)
                                                                                        .expect("every choice is a slot pick of some outfit");
                                                                                    actions.push(Act::Outfit(name.clone(), k));
                                                                                }
                                                                            }
                                                                        })
                                                                })
                                                                .inner;
                                                            if let Some(Some(i)) = picked {
                                                                combo.response.on_hover_text(&parts[i].full);
                                                            }
                                                            ui.allocate_ui_with_layout(
                                                                egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                                                                egui::Layout::left_to_right(egui::Align::Center),
                                                                |ui| {
                                                                    ui.set_min_width(ui.available_width());
                                                                    ui.add(egui::Label::new(theme::disp_text(&format!("slot {}", n_slot + 1), theme::style_eyebrow(), theme::DIM)).truncate());
                                                                },
                                                            );
                                                        }));
                                                    }
                                                    ui.add_space(6.0);
                                                }
                                            });
                                        }
                                        // Rotors — each `PgRotorBoneController` of the model's
                                        // templates, at the helicopter's rotor speed.
                                        if !p.rotors.is_empty() {
                                            let r_badge = format!("{} · speed {:.2}", p.rotors.len(), p.rotor_speed());
                                            theme::section(ui, "Rotors", Some(&r_badge), true, |ui| {
                                                if p.heli.is_some() {
                                                    ui.horizontal(|ui| {
                                                        if theme::pill(ui, "spin up", p.rotor_input > 0.0).clicked() {
                                                            actions.push(Act::RotorInput(1.0));
                                                        }
                                                        if theme::pill(ui, "spin down", p.rotor_input <= 0.0).clicked() {
                                                            actions.push(Act::RotorInput(0.0));
                                                        }
                                                    });
                                                    ui.add_space(4.0);
                                                }
                                                let speed = p.rotor_speed();
                                                for (c, _) in &p.rotors {
                                                    let s = c.shows(speed, false);
                                                    let what = match (s.blades, s.blur) {
                                                        (true, true) => "blades + blur",
                                                        (true, false) => "blades",
                                                        (false, true) => "blur",
                                                        (false, false) => "none",
                                                    };
                                                    theme::kv(
                                                        ui,
                                                        &name_or_hash(&index, c.hub),
                                                        theme::disp_text(what, theme::style_mono_body(), theme::TX),
                                                    );
                                                }
                                            });
                                        }
                                        // Destruction — the ENGINE's state machine, interactive:
                                        // pick any node's state and its OWN SHOW/Hide script
                                        // re-executes over the mesh. All labels come from game
                                        // data (state/node name hashes, resolved where known).
                                        if let Some(sm) = p.machine.clone() {
                                            let nstates: usize =
                                                sm.nodes.iter().map(|n| n.states.len()).sum();
                                            let d_badge =
                                                format!("{} nodes · {nstates} states", sm.nodes.len());
                                            theme::section(ui, "Destruction", Some(&d_badge), false, |ui| {
                                                // HEALTH drives the machine — full = pristine, dropping
                                                // = damaged/on-fire, 0 = wreck.
                                                ui.horizontal(|ui| {
                                                    theme::eyebrow(ui, "Health");
                                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                        if ui.small_button("wreck").clicked() {
                                                            actions.push(Act::SetHealth(0.0));
                                                        }
                                                        if ui.small_button("full").clicked() {
                                                            actions.push(Act::SetHealth(1.0));
                                                        }
                                                    });
                                                });
                                                ui.add_space(4.0);
                                                let mut hp = p.health * 100.0;
                                                // The rail takes the row less the value box, sized
                                                // for its widest reading ("100%").
                                                let value_w = {
                                                    let s = ui.spacing();
                                                    let text = ui.fonts_mut(|f| {
                                                        f.layout_no_wrap(
                                                            "100%".into(),
                                                            egui::TextStyle::Button.resolve(ui.style()),
                                                            theme::TX,
                                                        )
                                                        .size()
                                                        .x
                                                    });
                                                    (text + 2.0 * s.button_padding.x).max(s.interact_size.x)
                                                };
                                                let rail = (ui.available_width() - value_w - ui.spacing().item_spacing.x).max(60.0);
                                                if theme::scrub(
                                                    ui,
                                                    rail,
                                                    egui::Slider::new(&mut hp, 0.0..=100.0).suffix("%").fixed_decimals(0),
                                                )
                                                .changed()
                                                {
                                                    actions.push(Act::SetHealth(hp / 100.0));
                                                }
                                                ui.weak("drives the state machine from damage — the states are the engine's");
                                                ui.add_space(8.0);
                                                theme::eyebrow(ui, "State machine — pick a node's state");
                                                ui.add_space(5.0);
                                                let hier: std::collections::HashSet<u32> =
                                                    p.hier.iter().copied().collect();
                                                let resolve = |h: u32| {
                                                    let tag = if hier.contains(&h) { "@" } else { "" };
                                                    format!("{tag}{}", name_or_hash(&index, h))
                                                };
                                                // Tier-3: the decoded enter/exit COMMAND SCRIPTS (raw
                                                // hashes → SHOW/HIDE/SetState) are format-level detail,
                                                // hidden behind Advanced so the node/state picker stays
                                                // clean for the common case.
                                                let show_scripts = theme::advanced(
                                                    ui,
                                                    "destr-scripts",
                                                    |ui| {
                                                        ui.label(theme::disp_text(
                                                            "enter/exit command scripts, shown per selected state below",
                                                            theme::style_eyebrow(),
                                                            theme::FAINT,
                                                        ));
                                                    },
                                                );
                                                ui.add_space(3.0);
                                                // One row per node: its name, then its current state
                                                // as a dropdown over the node's own states.
                                                for (ni, node) in sm.nodes.iter().enumerate() {
                                                    let cur = p.node_state.get(ni).copied().unwrap_or(0);
                                                    // Right to left: the dropdown takes its width first
                                                    // and the name is cut to what is left. Inside a row,
                                                    // so the layout takes one line, not the column.
                                                    ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                        let combo_w = (ui.available_width() * 0.55).floor().max(110.0);
                                                        let shown = node
                                                            .states
                                                            .get(cur)
                                                            .map(|st| name_or_hash(&index, st.name_hash))
                                                            .unwrap_or_else(|| "no states".into());
                                                        // `truncate` fits the combo to the width it is given, so give it only its column.
                                                        let column = egui::vec2(combo_w, ui.spacing().interact_size.y);
                                                        ui.allocate_ui_with_layout(column, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                            egui::ComboBox::from_id_salt(("machine_state", ni))
                                                                .selected_text(egui::RichText::new(shown).monospace().color(theme::TX))
                                                                .width(combo_w)
                                                                .truncate()
                                                                .show_ui(ui, |ui| {
                                                                    for (si, st) in node.states.iter().enumerate() {
                                                                        if ui
                                                                            .selectable_label(cur == si, egui::RichText::new(name_or_hash(&index, st.name_hash)).monospace())
                                                                            .clicked()
                                                                        {
                                                                            actions.push(Act::NodeState(ni, si));
                                                                        }
                                                                    }
                                                                });
                                                        });
                                                        ui.allocate_ui_with_layout(
                                                            egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                                                            egui::Layout::left_to_right(egui::Align::Center),
                                                            |ui| {
                                                                ui.set_min_width(ui.available_width());
                                                                ui.add(egui::Label::new(theme::disp_text(
                                                                    name_or_hash(&index, node.name_hash),
                                                                    theme::style_eyebrow(),
                                                                    theme::TX,
                                                                )).truncate());
                                                            },
                                                        );
                                                    }));
                                                    if show_scripts {
                                                        if let Some(st) = node.states.get(cur) {
                                                            let enter = mercs2_formats::orchestrator::decode_script(&st.enter, resolve);
                                                            if !enter.is_empty() {
                                                                ui.label(egui::RichText::new(format!("→ {enter}")).monospace().color(theme::FAINT));
                                                            }
                                                            let exit = mercs2_formats::orchestrator::decode_script(&st.exit, resolve);
                                                            if !exit.is_empty() {
                                                                ui.label(egui::RichText::new(format!("← {exit}")).monospace().color(theme::FAINT));
                                                            }
                                                        }
                                                        ui.add_space(6.0);
                                                    }
                                                    ui.add_space(2.0);
                                                }
                                                ui.weak("@name = a HIER node of this model");
                                            });
                                        }
                                        let seg_badge = format!(
                                            "{} / {} drawn",
                                            p.draws.len() - p.hidden.len(),
                                            p.draws.len()
                                        );
                                        theme::section(ui, "Segments", Some(&seg_badge), false, |ui| {
                                            // THE disassembly view. Per mesh: its seg_id (INDX[group]),
                                            // its real mount NODE (from SEGM[INDX[group]]), its LOD mask,
                                            // its material \u{2014} and when it is NOT drawn, WHICH CLAUSE
                                            // gated it. This is what makes the panel map to the picture.
                                            // Does the engine's gate draw this mesh: its LOD mask meets
                                            // the view tier and its mount node is switched on.
                                            let gate = |d: &DrawGroup| {
                                                let lod_ok = (p.tier & d.lod_mask) != 0;
                                                let node_ok = d.node < 0
                                                    || p.node_enable
                                                        .get(d.node as usize)
                                                        .copied()
                                                        .unwrap_or(true);
                                                (lod_ok, node_ok)
                                            };
                                            let passing = p
                                                .draws
                                                .iter()
                                                .filter(|d| {
                                                    let (l, n) = gate(d);
                                                    l && n
                                                })
                                                .count();
                                            // Drawn = the meshes the gate passes, including any hidden
                                            // by hand so they can be turned back on; All = every mesh.
                                            let scope_id = ui.make_persistent_id("segments_all");
                                            let mut all = ui.data_mut(|d| d.get_temp::<bool>(scope_id).unwrap_or(false));
                                            ui.horizontal_wrapped(|ui| {
                                                if theme::pill(ui, &format!("Drawn {passing}"), !all).clicked() {
                                                    all = false;
                                                }
                                                if theme::pill(ui, &format!("All {}", p.draws.len()), all).clicked() {
                                                    all = true;
                                                }
                                            });
                                            ui.data_mut(|d| d.insert_temp(scope_id, all));
                                            let mut hr = p.hide_ruin;
                                            if ui
                                                .checkbox(&mut hr, "Hide *_ruin* sub-strips")
                                                .changed()
                                            {
                                                actions.push(Act::ToggleRuin);
                                            }
                                            ui.add_space(3.0);
                                            for gi in 0..p.draws.len() {
                                                let d = p.draws[gi].clone();
                                                // Why is this mesh not drawn? Ask the gate.
                                                let (lod_ok, node_ok) = gate(&d);
                                                if !all && !(lod_ok && node_ok) {
                                                    continue;
                                                }
                                                let tris = d.index_count / 3;
                                                let (diff, norm, spec) =
                                                    (d.diffuse, d.normal, d.specular);
                                                let tex = diff
                                                    .map(|h| name_or_hash(&index, h))
                                                    .unwrap_or_else(|| "-".into());
                                                let hidden = p.hidden.contains(&gi);
                                                let (mark, why) = if lod_ok && node_ok && hidden {
                                                    ("x", "hidden by hand".to_string())
                                                } else if !lod_ok {
                                                    ("x", format!(
                                                        "LOD: mask 0x{:02X} shares no bit with view_state 0x{:02X}",
                                                        d.lod_mask, p.tier))
                                                } else if !node_ok {
                                                    ("x", format!(
                                                        "DESTRUCTION: node {} is switched off in this state",
                                                        d.node))
                                                } else {
                                                    ("*", "drawn".to_string())
                                                };
                                                let node_lbl = if d.node < 0 {
                                                    "-".to_string()
                                                } else {
                                                    p.hier_nodes
                                                        .get(d.node as usize)
                                                        .map(|h| name_or_hash(&index, h.hash))
                                                        .unwrap_or_else(|| d.node.to_string())
                                                };
                                                let _ = mark;
                                                // Framed chip, coloured by draw state: green =
                                                // drawn, neutral+faint = filtered/hidden, brass
                                                // border when selected. Columns: material (cut to
                                                // fit), then LOD tier · tri count · status on the
                                                // right. seg/node/mask are in the hover.
                                                let drawn = lod_ok && node_ok && !hidden;
                                                let (fill, border, statusc, statustxt) =
                                                    if !lod_ok || !node_ok {
                                                        (theme::G0, theme::LINE, theme::FAINT, "✖ filtered")
                                                    } else if hidden {
                                                        (theme::G0, theme::LINE, theme::DIM, "· hidden")
                                                    } else {
                                                        (theme::GOOD_SOFT, theme::GOOD_DK, theme::GOOD, "✔ drawn")
                                                    };
                                                let border = if p.sel_group == gi { theme::BRASS } else { border };
                                                let why = format!(
                                                    "{why}\nseg {} · node {} ({node_lbl}) · mask 0x{:02X} · {tex}",
                                                    d.seg_id, d.node, d.lod_mask
                                                );
                                                let resp = theme::row_chip(ui, fill, border, |ui| {
                                                    let mut vis = !hidden;
                                                    if ui.checkbox(&mut vis, "").changed() {
                                                        actions.push(Act::GroupToggle(gi));
                                                    }
                                                    // Right columns first, so the name gets
                                                    // exactly the width left and is cut there.
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(egui::Align::Center),
                                                        |ui| {
                                                            ui.label(egui::RichText::new(statustxt).small().color(statusc));
                                                            ui.add_space(6.0);
                                                            ui.label(egui::RichText::new(format!("{tris} tri")).monospace().color(theme::DIM));
                                                            ui.add_space(6.0);
                                                            ui.label(
                                                                egui::RichText::new(lod_levels(d.lod_mask))
                                                                    .monospace()
                                                                    .color(theme::FAINT),
                                                            );
                                                            ui.allocate_ui_with_layout(
                                                                egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                                                                egui::Layout::left_to_right(egui::Align::Center),
                                                                |ui| {
                                                                    ui.set_min_width(ui.available_width());
                                                                    ui.add(
                                                                        egui::Label::new(
                                                                            egui::RichText::new(&tex).small()
                                                                                .color(if drawn { theme::TX } else { theme::DIM }),
                                                                        )
                                                                        .truncate()
                                                                        .selectable(false),
                                                                    );
                                                                },
                                                            );
                                                        },
                                                    );
                                                });
                                                let resp = resp.on_hover_text(&why);
                                                if resp.clicked() {
                                                    p.sel_group = gi;
                                                }
                                                theme::context_menu(&resp, |ui| {
                                                        if ui.button("Isolate (hide others)").clicked() {
                                                            actions.push(Act::IsolateGroup(gi));
                                                            ui.close();
                                                        }
                                                        if ui.button("Show all groups").clicked() {
                                                            actions.push(Act::ShowAllGroups);
                                                            ui.close();
                                                        }
                                                        if ui.button("Toggle visibility").clicked() {
                                                            actions.push(Act::GroupToggle(gi));
                                                            ui.close();
                                                        }
                                                        ui.separator();
                                                        for (slot, h) in [
                                                            ("diffuse", diff),
                                                            ("normal", norm),
                                                            ("specular", spec),
                                                        ] {
                                                            if let Some(h) = h {
                                                                if ui
                                                                    .button(format!(
                                                                        "Copy {slot} hash 0x{h:08X}"
                                                                    ))
                                                                    .clicked()
                                                                {
                                                                    ui.ctx().copy_text(format!("0x{h:08X}"));
                                                                    ui.close();
                                                                }
                                                            }
                                                        }
                                                        if let Some(h) = diff {
                                                            if ui.button("Copy diffuse name").clicked() {
                                                                ui.ctx().copy_text(name_or_hash(&index, h));
                                                                ui.close();
                                                            }
                                                        }
                                                    });
                                            }
                                        }); // ── end Segments section ──
                                        let src = p
                                            .character_set
                                            .as_deref()
                                            .map(|c| format!("character:{c}"))
                                            .unwrap_or_else(|| "generic".into());
                                        let anim_badge = format!("{} clips · {src}", p.clip_catalog.len());
                                        theme::section(ui, "Animation", Some(&anim_badge), true, |ui| {
                                            if let Some(ci) = p.cur_clip {
                                                let hash = p.clip_catalog[ci].hash;
                                                if let Some(Some(c)) = p.clip_cache.get(&hash) {
                                                    let dur = c.clip.duration.max(1e-3);
                                                    ui.horizontal(|ui| {
                                                        if ui
                                                            .button(if p.playing { "⏸" } else { "▶" })
                                                            .clicked()
                                                        {
                                                            actions.push(Act::PlayPause);
                                                        }
                                                        if ui.button("⏹").clicked() {
                                                            actions.push(Act::ClipStop);
                                                        }
                                                        ui.monospace(format!(
                                                            "{:>5.2} / {dur:.2}s",
                                                            p.anim_time
                                                        ));
                                                    });
                                                    theme::scrub(
                                                        ui,
                                                        ui.available_width(),
                                                        egui::Slider::new(&mut p.anim_time, 0.0..=dur).show_value(false),
                                                    );
                                                }
                                                // The playing clip itself, when it has no name: the names
                                                // its rows crack to (`mercs2_probe clip-names`), each with
                                                // its evidence and Accept, then a field like a value's.
                                                let clip_hash = p.clip_catalog[ci].hash;
                                                if !index.names.contains_key(&clip_hash) {
                                                    ui.add_space(4.0);
                                                    ui.horizontal(|ui| {
                                                        ui.label(egui::RichText::new("Clip").small().color(theme::TX));
                                                        ui.label(egui::RichText::new(format!("0x{clip_hash:08X}")).monospace().color(theme::FAINT));
                                                    });
                                                    match &state_namer {
                                                        Err(e) => {
                                                            ui.label(egui::RichText::new(e.as_str()).small().color(theme::BAD));
                                                        }
                                                        Ok(n) => {
                                                            match &n.proposals {
                                                                Err(e) => {
                                                                    ui.add(
                                                                        egui::Label::new(egui::RichText::new(e.as_str()).small().color(theme::FAINT))
                                                                            .truncate(),
                                                                    );
                                                                }
                                                                Ok(ps) => {
                                                                    for pr in ps.of(clip_hash) {
                                                                        ui.horizontal(|ui| {
                                                                            if ui.button("Accept").clicked() {
                                                                                actions.push(Act::NameValue(clip_hash, pr.name.clone()));
                                                                            }
                                                                            ui.add(
                                                                                egui::Label::new(
                                                                                    egui::RichText::new(format!("proposed: {}", pr.name)).small().color(theme::BRASS),
                                                                                )
                                                                                .truncate(),
                                                                            );
                                                                        });
                                                                        ui.add(
                                                                            egui::Label::new(egui::RichText::new(pr.evidence.as_str()).small().color(theme::FAINT))
                                                                                .truncate(),
                                                                        );
                                                                    }
                                                                }
                                                            }
                                                            name_field(ui, name_drafts.entry(clip_hash).or_default(), clip_hash, &mut actions);
                                                        }
                                                    }
                                                }
                                                // The playing clip's unnamed table values: each with the
                                                // consumers that hold it, a field, and the word orders of
                                                // the field whose hash is the value (`crate::statenamer`).
                                                let unnamed: Vec<(&'static str, u32)> = p.clip_catalog[ci]
                                                    .values
                                                    .iter()
                                                    .copied()
                                                    .filter(|(_, v)| !index.names.contains_key(v))
                                                    .collect();
                                                for (col, v) in unnamed {
                                                    ui.add_space(4.0);
                                                    ui.horizontal(|ui| {
                                                        ui.label(egui::RichText::new(col).small().color(theme::TX));
                                                        ui.label(egui::RichText::new(format!("0x{v:08X}")).monospace().color(theme::FAINT));
                                                    });
                                                    match &state_namer {
                                                        Err(e) => {
                                                            ui.label(egui::RichText::new(e.as_str()).small().color(theme::BAD));
                                                        }
                                                        Ok(n) => {
                                                            for c in n.consumers.of(v) {
                                                                ui.add(
                                                                    egui::Label::new(egui::RichText::new(c.as_str()).small().color(theme::FAINT))
                                                                        .truncate(),
                                                                );
                                                            }
                                                            name_field(ui, name_drafts.entry(v).or_default(), v, &mut actions);
                                                        }
                                                    }
                                                }
                                            }
                                            ui.checkbox(&mut unnamed_only, egui::RichText::new("unnamed only").small());
                                            // Only the visible rows are laid out: a character's catalog
                                            // holds every in-vehicle clip too, thousands of rows.
                                            let shown: Vec<usize> = (0..p.clip_catalog.len())
                                                .filter(|&i| {
                                                    !unnamed_only
                                                        || p.clip_catalog[i].values.iter().any(|(_, v)| !index.names.contains_key(v))
                                                })
                                                .collect();
                                            // One clip chip: its content row, 5 px inner margin above and
                                            // below, a 1 px border each side and its 4 px bottom margin.
                                            let row_h = ui.spacing().interact_size.y + 16.0;
                                            theme::scroll_vertical()
                                                .max_height(580.0)
                                                .id_salt("clip_scroll")
                                                .show_rows(ui, row_h, shown.len(), |ui, range| {
                                                    for &i in &shown[range] {
                                                        let e = &p.clip_catalog[i];
                                                        let (chash, chandle, clabel) = (
                                                            e.hash,
                                                            e.handles.first().copied(),
                                                            e.label.clone(),
                                                        );
                                                        let (dur, unbound) = match p.clip_cache.get(&chash) {
                                                            Some(Some(c)) => (Some(c.clip.duration), false),
                                                            Some(None) => (None, true),
                                                            None => (None, false),
                                                        };
                                                        let sel = p.cur_clip == Some(i);
                                                        let (fill, bord) = if sel {
                                                            (theme::BRASS_SOFT, theme::BRASS_DK)
                                                        } else {
                                                            (theme::G0, theme::LINE)
                                                        };
                                                        // Name (corpus or procedural) prominent, hash
                                                        // dim, duration / bind-state right-aligned.
                                                        // A clip with no name shows the first name proposed for
                                                        // it, marked as unreviewed until Accept writes it.
                                                        let proposed = match (&state_namer, index.names.contains_key(&e.hash)) {
                                                            (Ok(n), false) => n.proposals.as_ref().ok().and_then(|ps| ps.of(e.hash).first()),
                                                            _ => None,
                                                        };
                                                        let nm = match proposed {
                                                            Some(pr) => format!("{} (proposed)", pr.name),
                                                            None => e.name.clone().unwrap_or_else(|| format!("clip {}", i + 1)),
                                                        };
                                                        // Right to left, so the name is cut to the width
                                                        // the hash and duration leave rather than pushing
                                                        // the row (and the panel) wider.
                                                        let mut resp = theme::row_chip(ui, fill, bord, |ui| {
                                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                                if let Some(d) = dur {
                                                                    ui.label(egui::RichText::new(format!("{d:.2}s")).monospace().color(theme::GOOD));
                                                                } else if unbound {
                                                                    ui.label(egui::RichText::new("unbound").small().color(theme::FAINT));
                                                                }
                                                                ui.label(egui::RichText::new(format!("0x{chash:08X}")).monospace().color(theme::FAINT));
                                                                ui.allocate_ui_with_layout(
                                                                    egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                                                                    egui::Layout::left_to_right(egui::Align::Center),
                                                                    |ui| {
                                                                        ui.set_min_width(ui.available_width());
                                                                        ui.add(
                                                                            egui::Label::new(egui::RichText::new(nm).small().color(if sel { theme::BRASS } else { theme::TX }))
                                                                                .truncate()
                                                                                .selectable(false),
                                                                        );
                                                                    },
                                                                );
                                                            });
                                                        });
                                                        if let Some(h) = chandle {
                                                            resp = resp.on_hover_text(format!("ActionTable Handle 0x{h:08X}"));
                                                        }
                                                        if resp.clicked() {
                                                            actions.push(Act::ClipSel(i));
                                                        }
                                                        theme::context_menu(&resp, |ui| {
                                                            if ui.button("Play").clicked() {
                                                                actions.push(Act::ClipSel(i));
                                                                ui.close();
                                                            }
                                                            ui.separator();
                                                            if ui.button("Copy clip name").clicked() {
                                                                ui.ctx().copy_text(clabel.clone());
                                                                ui.close();
                                                            }
                                                            if ui
                                                                .button(format!("Copy clip hash 0x{chash:08X}"))
                                                                .clicked()
                                                            {
                                                                ui.ctx().copy_text(format!("0x{chash:08X}"));
                                                                ui.close();
                                                            }
                                                            if let Some(h) = chandle {
                                                                if ui
                                                                    .button(format!("Copy Handle 0x{h:08X}"))
                                                                    .clicked()
                                                                {
                                                                    ui.ctx().copy_text(format!("0x{h:08X}"));
                                                                    ui.close();
                                                                }
                                                            }
                                                        });
                                                    }
                                                });
                                        }); // ── end Animation section ──
                                        // Game scripts that mention this asset — literal corpus
                                        // search hits (the needle used is shown; decompiled Lua
                                        // is game data).
                                        if !p.lua_refs.is_empty() {
                                            let lua_badge =
                                                format!("\"{}\" · {}", p.lua_needle, p.lua_refs.len());
                                            theme::section(ui, "Game scripts", Some(&lua_badge), false, |ui| {
                                                theme::scroll_vertical()
                                                    .max_height(520.0)
                                                    .id_salt("lua_refs_scroll")
                                                    .show(ui, |ui| {
                                                        for (path, lines) in &p.lua_refs {
                                                            // Click = open the whole script in
                                                            // the read-only Lua viewer, jumped
                                                            // to the first match.
                                                            let row = ui
                                                                .link(
                                                                    egui::RichText::new(
                                                                        path.as_str(),
                                                                    )
                                                                    .monospace(),
                                                                )
                                                                .on_hover_text(
                                                                    "open in the Lua viewer",
                                                                );
                                                            if row.clicked() {
                                                                actions.push(Act::LuaOpen(
                                                                    path.clone(),
                                                                ));
                                                            }
                                                            theme::context_menu(&row, |ui| {
                                                                if ui.button("Open script").clicked() {
                                                                    actions.push(Act::LuaOpen(
                                                                        path.clone(),
                                                                    ));
                                                                    ui.close();
                                                                }
                                                                if ui.button("Copy script path").clicked() {
                                                                    ui.ctx().copy_text(path.clone());
                                                                    ui.close();
                                                                }
                                                            });
                                                            for l in lines {
                                                                ui.weak(format!("  {l}"));
                                                            }
                                                        }
                                                    });
                                            }); // ── end Game scripts section ──
                                        }
                                        let skel_badge = format!("{} bones", p.rig.len());
                                        theme::section(ui, "Skeleton", Some(&skel_badge), false, |ui| {
                                            ui.weak("hover = highlight in view, click = pin");
                                            theme::scroll_vertical()
                                                .max_height(620.0)
                                                .id_salt("hier_scroll")
                                                .show(ui, |ui| {
                                                    for (i, b) in p.rig.iter().enumerate() {
                                                        let mut depth = 0usize;
                                                        let mut cur = b.parent;
                                                        while cur >= 0 && depth < 16 {
                                                            depth += 1;
                                                            cur = p.rig[cur as usize].parent;
                                                        }
                                                        let bhash = b.name_hash;
                                                        let bname = name_or_hash(&index, bhash);
                                                        let named = index.names.contains_key(&bhash);
                                                        // Two-tone tree row: dim depth indent + index,
                                                        // then the bone name (bright if named, dim if
                                                        // it fell back to a hash).
                                                        let mut job = egui::text::LayoutJob::default();
                                                        let fmt = |color: egui::Color32| egui::TextFormat {
                                                            font_id: theme::font(&egui::TextStyle::Monospace),
                                                            color,
                                                            ..Default::default()
                                                        };
                                                        job.append(&"  ".repeat(depth), 0.0, fmt(theme::FAINT));
                                                        job.append(&format!("{i:>3}  "), 0.0, fmt(theme::FAINT));
                                                        job.append(&bname, 0.0, fmt(if named { theme::TX } else { theme::DIM }));
                                                        let row = ui.selectable_label(sel_bone == Some(i), job);
                                                        if row.hovered() {
                                                            hovered_bone = Some(i);
                                                        }
                                                        if row.clicked() {
                                                            sel_bone = if sel_bone == Some(i) {
                                                                None
                                                            } else {
                                                                Some(i)
                                                            };
                                                        }
                                                        theme::context_menu(&row, |ui| {
                                                            if ui
                                                                .button(format!("Copy hash 0x{bhash:08X}"))
                                                                .clicked()
                                                            {
                                                                ui.ctx().copy_text(format!("0x{bhash:08X}"));
                                                                ui.close();
                                                            }
                                                            if ui.button("Copy bone name").clicked() {
                                                                ui.ctx().copy_text(bname.clone());
                                                                ui.close();
                                                            }
                                                            ui.separator();
                                                            if ui
                                                                .button(if sel_bone == Some(i) {
                                                                    "Unpin highlight"
                                                                } else {
                                                                    "Pin highlight"
                                                                })
                                                                .clicked()
                                                            {
                                                                sel_bone = if sel_bone == Some(i) {
                                                                    None
                                                                } else {
                                                                    Some(i)
                                                                };
                                                                ui.close();
                                                            }
                                                        });
                                                    }
                                                });
                                        }); // ── end Skeleton section ──
                                    }
                                }
                              } // ── end Inspect inspector ──
                              if matches!(eff, Workbench::Mods) {
                                // ── Interaction hardpoints: a vehicle's `hp_*` HIER nodes (seat you
                                // enter at, exhausts, wheels, muzzle). Conform at a different SIZE and
                                // these stay where the DONOR's were — the seat floats off the model —
                                // so re-place them HERE, on the model, then copy the --node-at args. ──
                                if let Some(p) = &preview {
                                    theme::section(ui, "Interaction hardpoints", None, true, |ui| {
                                            ui.checkbox(&mut show_hardpoints, "show markers in viewport");
                                            ui.checkbox(&mut show_nodes, "show ALL node markers")
                                                .on_hover_text("green = positioned attach node (rotor/skid/seat/tail/hardpoint) · grey = structural");
                                            if hp_names.is_empty() {
                                                let hashes: Vec<u32> = p.rig.iter().map(|b| b.name_hash).collect();
                                                hp_names = resolve_node_names(&hashes, &index.names);
                                            }
                                            let mut hps: Vec<(usize, String, [f32; 3])> = Vec::new();
                                            for (i, b) in p.rig.iter().enumerate() {
                                                if let Some(n) = hp_names.get(&b.name_hash) {
                                                    if n.starts_with("hp_") {
                                                        let w = [b.world_bind[3][0], b.world_bind[3][1], b.world_bind[3][2]];
                                                        let pos = hp_edits.get(&i).copied().unwrap_or(w);
                                                        hps.push((i, n.clone(), pos));
                                                    }
                                                }
                                            }
                                            if hps.is_empty() {
                                                ui.weak("no hp_* nodes resolved for this model");
                                            } else {
                                                ui.weak(format!("{} hardpoints — the SEAT is where the player enters", hps.len()));
                                                ui.add_space(4.0);
                                                // A table: X/Y/Z column headers, then striped rows —
                                                // contiguous bands (zero inter-row spacing), each a
                                                // fixed 26px tall so the name and cells share one
                                                // centred line. No inner scroll — the panel scrolls.
                                                theme::vec3_header(ui, "hardpoint");
                                                ui.add_space(2.0);
                                                let mut hp_click: Option<usize> = None;
                                                let mut hp_edit: Option<(usize, [f32; 3])> = None;
                                                ui.vertical(|ui| {
                                                    ui.spacing_mut().item_spacing.y = 0.0;
                                                    for (ri, (idx, name, pos)) in hps.iter().enumerate() {
                                                    let selrow = hp_selected == Some(*idx);
                                                    let mut v = *pos;
                                                    let band = if selrow {
                                                        theme::BRASS_SOFT
                                                    } else {
                                                        theme::row_stripe(ri % 2 == 1)
                                                    };
                                                    egui::Frame::NONE
                                                        .fill(band)
                                                        .inner_margin(egui::Margin { left: 0, right: 0, top: 2, bottom: 2 })
                                                        .show(ui, |ui| {
                                                        ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 4.0;
                                                        let col = if selrow { theme::BRASS } else { theme::TX };
                                                        // Left-aligned name in the shared splitter
                                                        // column, same 22px height as the cells so it
                                                        // centres on the same line.
                                                        let lw = theme::field_label_w(ui.available_width());
                                                        let clicked = ui
                                                            .allocate_ui_with_layout(
                                                                egui::vec2(lw, 22.0),
                                                                egui::Layout::left_to_right(egui::Align::Center),
                                                                |ui| {
                                                                    ui.set_min_width(lw);
                                                                    ui.set_min_height(22.0);
                                                                    ui.add(
                                                                        egui::Label::new(theme::disp_text(name, theme::style_eyebrow(), col))
                                                                            .truncate()
                                                                            .sense(egui::Sense::click()),
                                                                    )
                                                                    .on_hover_text(name.as_str())
                                                                    .clicked()
                                                                },
                                                            )
                                                            .inner;
                                                        if clicked {
                                                            hp_click = Some(*idx);
                                                        }
                                                        if theme::vec3_field(ui, "", &mut v, 0.02) {
                                                            hp_edit = Some((*idx, v));
                                                        }
                                                        });
                                                    });
                                                    }
                                                });
                                                if let Some(idx) = hp_click {
                                                    hp_selected = if hp_selected == Some(idx) { None } else { Some(idx) };
                                                }
                                                if let Some((idx, v)) = hp_edit {
                                                    hp_edits.insert(idx, v);
                                                    hp_selected = Some(idx);
                                                }
                                                ui.add_space(4.0);
                                                ui.horizontal(|ui| {
                                                    if ui.button("reset").clicked() {
                                                        hp_edits.clear();
                                                    }
                                                    if ui.button("copy --node-at args").clicked() {
                                                        let args: Vec<String> = hp_edits
                                                            .iter()
                                                            .map(|(n, v)| format!("--node-at {n}:{:.3},{:.3},{:.3}", v[0], v[1], v[2]))
                                                            .collect();
                                                        let joined = args.join(" ");
                                                        ui.ctx().copy_text(joined.clone());
                                                        status = if joined.is_empty() {
                                                            "no hardpoint edits to copy".to_string()
                                                        } else {
                                                            format!("copied: {joined}")
                                                        };
                                                    }
                                                });
                                            }
                                        });
                                }
                                // ── Mod project: queue NOVEL new-hash assets and publish them
                                // as a patch WAD (docs/modernization/workshop_publish_pipeline.md
                                // M3). Flow: preview/select the donor model → drag-drop the
                                // import → name it → Add → Publish. ──
                                theme::section(ui, "Mod project", Some(&format!("{} queued", mod_items.len())), false, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label("donor:");
                                        match &mod_donor {
                                            Some((h, l)) => {
                                                ui.monospace(format!("0x{h:08X}"));
                                                ui.label(l.as_str());
                                            }
                                            None => {
                                                ui.weak("none");
                                            }
                                        }
                                    });
                                    ui.horizontal(|ui| {
                                        if ui
                                            .button("Donor ← selected model")
                                            .on_hover_text(
                                                "use the model selected in the browser as the \
                                                 donor container (its rig/materials host the \
                                                 injected geometry)",
                                            )
                                            .clicked()
                                            && kind == Kind::Model
                                        {
                                            if let Some(&ri) = filtered.get(sel) {
                                                let row = &index.rows(Kind::Model)[ri];
                                                actions.push(Act::ModDonor(row.hash, row.label()));
                                            }
                                        }
                                        ui.label("host group:");
                                        ui.add(egui::DragValue::new(&mut mod_group).range(0..=63));
                                    });
                                    // ── Conform transform: place & scale the import against the
                                    // donor. Fields bake into the export (external_mesh_transformed);
                                    // `live` drives the pedestal so it moves in the viewport. ──
                                    ui.separator();
                                    ui.horizontal(|ui| {
                                        ui.strong("Conform");
                                        ui.checkbox(&mut conform_live, "live preview");
                                        ui.checkbox(&mut show_nodes, "show nodes")
                                            .on_hover_text("mark every HIER node of the previewed model — green = positioned attach point (rotor/skid/seat/hardpoint), grey = origin/structural — as spatial anchors to map geometry onto");
                                        if ui
                                            .button("Load donor ref")
                                            .on_hover_text("draw the donor template at the origin as a visual anchor")
                                            .clicked()
                                        {
                                            actions.push(Act::LoadDonorRef);
                                        }
                                        if ui
                                            .button("Auto-fit")
                                            .on_hover_text("seed scale + position from the donor's real geometry envelope (skids on the ground, centred)")
                                            .clicked()
                                        {
                                            actions.push(Act::ConformAutofit);
                                        }
                                    });
                                    ui.horizontal(|ui| {
                                        if theme::scalar_field(ui, "Scale", &mut conform_scale, 0.005) {
                                            conform_scale = conform_scale.clamp(0.0001, 1000.0);
                                        }
                                        if ui.small_button("reset").clicked() {
                                            conform_scale = 1.0;
                                            conform_t = [0.0; 3];
                                            conform_r = [0.0; 3];
                                        }
                                    });
                                    theme::vec3_field(ui, "Location", &mut conform_t, 0.02);
                                    theme::vec3_field(ui, "Rotation", &mut conform_r, 1.0);
                                    ui.checkbox(&mut conform_flip, "flip winding on export (fix inside-out faces)");
                                    ui.separator();
                                    ui.horizontal(|ui| {
                                        ui.label("name:");
                                        ui.add(egui::TextEdit::singleline(&mut mod_name).margin(theme::TEXT_EDIT_MARGIN));
                                    });
                                    if !mod_name.is_empty() {
                                        let h = mercs2_formats::hash::pandemic_hash_m2(&mod_name);
                                        let clash = index.names.contains_key(&h);
                                        ui.weak(format!(
                                            "m2 hash 0x{h:08X}{}",
                                            if clash { "  — COLLIDES with an existing name!" } else { "" }
                                        ));
                                    }
                                    let is_import = preview
                                        .as_ref()
                                        .is_some_and(|p| imported.contains_key(&p.hash));
                                    let can_add =
                                        is_import && mod_donor.is_some() && !mod_name.is_empty();
                                    if ui
                                        .add_enabled(
                                            can_add,
                                            egui::Button::new("Add: package current import"),
                                        )
                                        .clicked()
                                    {
                                        actions.push(Act::ModAdd(mod_name.clone()));
                                    }
                                    if !can_add {
                                        ui.weak(
                                            "needs an imported model on the pedestal, a donor, \
                                             and a name",
                                        );
                                    }
                                    if !mod_items.is_empty() {
                                        ui.separator();
                                        let mut remove: Option<usize> = None;
                                        for (i, it) in mod_items.iter().enumerate() {
                                            ui.horizontal(|ui| {
                                                ui.monospace(format!("0x{:08X}", it.hash));
                                                ui.label(it.name.as_str());
                                                ui.weak(format!(
                                                    "← {} g{}",
                                                    it.donor_label, it.target_group
                                                ));
                                                if ui.small_button("✖").clicked() {
                                                    remove = Some(i);
                                                }
                                            });
                                        }
                                        if let Some(i) = remove {
                                            actions.push(Act::ModRemove(i));
                                        }
                                    }
                                    ui.horizontal(|ui| {
                                        ui.label("output:");
                                        ui.add(egui::TextEdit::singleline(&mut mod_out).margin(theme::TEXT_EDIT_MARGIN));
                                    });
                                    let busy = publisher.is_some();
                                    if ui
                                        .add_enabled(
                                            !mod_items.is_empty() && !busy,
                                            egui::Button::new(if busy {
                                                "publishing…"
                                            } else {
                                                "Publish"
                                            }),
                                        )
                                        .clicked()
                                    {
                                        actions.push(Act::Publish);
                                    }
                                });
                              } // ── end Mods inspector ──
                              if matches!(eff, Workbench::Skeleton) {
                                ui.label(theme::disp_text("Skeleton retarget", egui::TextStyle::Heading, theme::TX));
                                match &retarget {
                                    None => {
                                        ui.add_space(4.0);
                                        if ui
                                            .add_enabled(phase == Phase::Ready, egui::Button::new("Import rigged model…"))
                                            .clicked()
                                        {
                                            actions.push(Act::ImportModel);
                                        }
                                        ui.add_space(4.0);
                                        ui.weak(
                                            "Load a rigged model (ValveBiped / Mixamo / Unreal / Call of \
                                             Duty). The workshop reads its joints + weights, detects the \
                                             rig, auto-maps each bone onto the target Mercs2 HIER skeleton, \
                                             and writes a conformed skin palette so the mesh animates on \
                                             Mercs2 clips.",
                                        );
                                    }
                                    Some(r) => {
                                        ui.weak(format!(
                                            "{} · {} source bones",
                                            r.convention.label(),
                                            r.source_bones.len()
                                        ));
                                        match &retarget_target {
                                            Some((_, tl)) => {
                                                ui.label(format!("target: {tl}"));
                                            }
                                            None => {
                                                ui.colored_label(theme::HAZARD, "← pick a target skeleton at left");
                                            }
                                        }
                                        ui.separator();
                                        theme::eyebrow(ui, &format!(
                                            "Bone map — {} / {} mapped",
                                            r.mapped_count(),
                                            r.source_bones.len()
                                        ));
                                        theme::scroll_vertical()
                                            .max_height(340.0)
                                            .id_salt("retarget_map_scroll")
                                            .show(ui, |ui| {
                                                egui::Grid::new("retarget_map")
                                                    .num_columns(3)
                                                    .striped(true)
                                                    .show(ui, |ui| {
                                                        for m in &r.map {
                                                            // Hovering a mapping row ghosts the mesh + highlights
                                                            // this (source) bone in the viewer.
                                                            if ui.monospace(m.source.as_str()).hovered() {
                                                                hover_skel = Some((m.source_index, true));
                                                            }
                                                            // Target cell = manual-override dropdown: pick any
                                                            // target bone, or clear to none. Pushes RetargetManual.
                                                            let cur = m
                                                                .target_name
                                                                .clone()
                                                                .unwrap_or_else(|| "— none —".into());
                                                            egui::ComboBox::from_id_salt(("tmap", m.source_index))
                                                                .selected_text(cur)
                                                                .width(160.0)
                                                                .show_ui(ui, |ui| {
                                                                    theme::scroll_vertical()
                                                                        .max_height(260.0)
                                                                        .show(ui, |ui| {
                                                                            if ui
                                                                                .selectable_label(m.target_index.is_none(), "— none —")
                                                                                .clicked()
                                                                            {
                                                                                actions.push(Act::RetargetManual(m.source_index, None));
                                                                            }
                                                                            for (ti, tn) in r.target_bones.iter().enumerate() {
                                                                                if ui
                                                                                    .selectable_label(m.target_index == Some(ti), tn.as_str())
                                                                                    .clicked()
                                                                                {
                                                                                    actions.push(Act::RetargetManual(m.source_index, Some(ti)));
                                                                                }
                                                                            }
                                                                        });
                                                                });
                                                            let (ct, col) = match m.confidence {
                                                                crate::retarget::Confidence::Auto => ("auto", theme::GOOD),
                                                                crate::retarget::Confidence::Fuzzy => ("fuzzy", theme::BRASS),
                                                                crate::retarget::Confidence::Manual => ("manual", theme::INFO),
                                                                crate::retarget::Confidence::Unmapped => ("unmapped", theme::BAD),
                                                            };
                                                            ui.colored_label(col, ct);
                                                            ui.end_row();
                                                        }
                                                    });
                                            });
                                        ui.separator();
                                        theme::eyebrow(ui, "Orientation fix");
                                        egui::Grid::new("retarget_orient").num_columns(2).show(ui, |ui| {
                                            ui.label("up axis");
                                            ui.monospace(r.up_axis_label());
                                            ui.end_row();
                                            ui.label("scale");
                                            ui.monospace(format!("{:.4}", r.scale));
                                            ui.end_row();
                                        });
                                        // Animation list + transport, right here on the Skeleton page —
                                        // populated after Apply retarget grafts the target's rig + clips.
                                        if let Some(p) = &preview {
                                            ui.separator();
                                            theme::eyebrow(ui, &format!("Animation \u{2014} {} clips", p.clip_catalog.len()));
                                            clip_player_compact(ui, p, &mut actions);
                                        }
                                    }
                                }
                              } // ── end Skeleton inspector ──
                            });
                        });
                        }

                        // ── VERB-BAR: the current workbench's primary actions.
                        //
                        // Registered AFTER the navigator and inspector, and as a TOP panel, so it
                        // spans only the CENTRE column. As a `bottom` panel declared before the
                        // side panels it ran the full width of the window, which put a second
                        // full-width bar under the status bar and read as chrome belonging to the
                        // whole app rather than verbs belonging to the page.
                        //
                        // brass = go, hazard = the irreversible. Every verb shows its shortcut.
                        // Not on Live: its header holds its verbs. ──
                        if eff != Workbench::Live {
                        egui::Panel::top("verbs")
                            .frame(crate::gui::panel_frame(
                                egui::Frame::side_top_panel(&ctx.global_style())
                                    .inner_margin(egui::Margin::symmetric(13, 5)),
                                crate::gui::SeparatorEdge::Bottom,
                            ))
                            .show(root, |ui| {
                            ui.horizontal(|ui| {
                                let has_preview = preview.is_some();
                                match eff {
                                    Workbench::Quartermaster => {
                                        qm_acts.extend(crate::quartermaster::verbs(ui, &qm, true));
                                    }
                                    Workbench::Saves => {
                                        saves_acts.extend(crate::saves::verbs(ui, &saves));
                                    }
                                    Workbench::Depot => {
                                        depot_acts.extend(crate::depotpage::verbs(ui, &depot_page));
                                    }
                                    // Missions owns its own verb bar: Jump-to-source / Add node /
                                    // Compile, which is what a blueprint editor needs, not Export /
                                    // textures.
                                    Workbench::Domain(crate::domain::Domain::Missions) => {
                                        missions_acts.extend(crate::missions::verbs(ui, &missions_panel));
                                    }
                                    // The Audio tab's verbs act on its clips: Play, Select all, Add to
                                    // Shipment, Export.
                                    // An open string table's verbs act on it, not on a model; a font
                                    // has none (no kind takes one).
                                    Workbench::Inspect
                                        if kind == Kind::Text && (text_page.table.is_some() || text_page.font.is_some()) =>
                                    {
                                        text_acts.extend(crate::textpage::verbs(ui, &text_page));
                                    }
                                    Workbench::Inspect if kind == Kind::Audio => {
                                        let playing = vo_player.as_ref().and_then(|p| p.status());
                                        audio_acts.extend(crate::audiopage::verbs(ui, &audio_page, playing));
                                    }
                                    Workbench::Level => {
                                        use crate::levelmap::{Mode, LENSES};
                                        if level_page.board == crate::levelpage::Board::World {
                                        for m in Mode::ALL {
                                            let on = level_page.map_ui.mode == m;
                                            if ui.selectable_label(on, m.label()).clicked() && !on {
                                                level_acts.push(crate::levelpage::LevelAct::Mode(m));
                                            }
                                        }
                                        ui.separator();
                                        if level_page.map_ui.mode.flat() {
                                            for (i, l) in LENSES.iter().enumerate().filter(|_| level_page.map_ui.mode == Mode::Map) {
                                                if theme::pill(ui, l, level_page.map_ui.lenses[i]).clicked() {
                                                    level_page.map_ui.lenses[i] = !level_page.map_ui.lenses[i];
                                                    level_acts.push(crate::levelpage::LevelAct::Map(crate::levelmap::MapAct::Settings));
                                                }
                                            }
                                            let selection = level_page.selection(layer_view.as_ref().map(|v| v.hash));
                                            if ui.add_enabled(selection.is_some(), egui::Button::new("Frame selection")).clicked() {
                                                level_page.map_ui.frame = selection;
                                            }
                                        } else {
                                            for t in crate::layerview::Tool::ALL {
                                                if ui.selectable_label(level_tool == t, t.label()).clicked() {
                                                    level_tool = t;
                                                }
                                            }
                                            ui.separator();
                                            if ui.add_enabled(layer_view.is_some(), egui::Button::new("Frame layer")).clicked() {
                                                actions.push(Act::LayerFrame);
                                            }
                                            if ui.add_enabled(layer_view.is_some(), egui::Button::new("Close layer")).on_hover_text("Back to the world state").clicked() {
                                                level_acts.push(crate::levelpage::LevelAct::CloseLayer);
                                            }
                                            if layer_view.is_some() {
                                                ui.menu_button("Show", |ui| {
                                                    for (label, on) in level_show.switches() {
                                                        ui.checkbox(on, label);
                                                    }
                                                });
                                            }
                                        }
                                        }
                                    }
                                    Workbench::Inspect if kind == Kind::Effect => {
                                        if ui.add_enabled(vfx_view.is_some(), egui::Button::new("Restart")).clicked() {
                                            vfx_acts.push(crate::vfxview::VfxAct::Restart);
                                        }
                                        ui.separator();
                                        let paused = vfx_view.as_ref().is_some_and(|v| v.paused);
                                        if ui.add_enabled(vfx_view.is_some(), egui::Button::new(if paused { "Play  Space" } else { "Pause  Space" })).clicked() {
                                            vfx_acts.push(crate::vfxview::VfxAct::Pause);
                                        }
                                    }
                                    // Driving: Export and textures act on the loaded model, and the
                                    // template picker chooses whose records the page reads.
                                    Workbench::Domain(crate::domain::Domain::Driving) => {
                                        if ui.add_enabled(has_preview, egui::Button::new("Export  F10")).clicked() {
                                            if let Some(p) = &preview {
                                                actions.push(Act::OpenExport(p.hash, p.label.clone()));
                                            }
                                        }
                                        ui.separator();
                                        if ui.add_enabled(has_preview, egui::Button::new("View textures  F3")).clicked() {
                                            actions.push(Act::TexOfPreview);
                                        }
                                        driving_acts.extend(crate::drivingpage::verbs(ui, &driving_page));
                                    }
                                    // A domain page shares Inspect's verbs — it is Inspect narrowed to
                                    // a lens, so Export / textures / clip act on the same loaded
                                    // model. (For a non-model domain there is no preview, so these
                                    // sit disabled, which reads correctly as "nothing loaded".)
                                    Workbench::Inspect | Workbench::Domain(_) => {
                                        if ui.add_enabled(has_preview, egui::Button::new("Export  F10")).clicked() {
                                            if let Some(p) = &preview {
                                                actions.push(Act::OpenExport(p.hash, p.label.clone()));
                                            }
                                        }
                                        ui.separator();
                                        if ui.add_enabled(has_preview, egui::Button::new("View textures  F3")).clicked() {
                                            actions.push(Act::TexOfPreview);
                                        }
                                        if ui.add_enabled(has_preview, egui::Button::new("Next clip  F4")).clicked() {
                                            actions.push(Act::ClipNav(1));
                                        }
                                    }
                                    Workbench::Mods => {
                                        if ui.button("Load donor ref").clicked() {
                                            actions.push(Act::LoadDonorRef);
                                        }
                                        if ui.add_enabled(has_preview, egui::Button::new("Auto-fit")).clicked() {
                                            actions.push(Act::ConformAutofit);
                                        }
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            let busy = publisher.is_some();
                                            let lbl = if busy { "publishing…" } else { "Publish patch WAD" };
                                            if theme::danger_button(ui, lbl, !mod_items.is_empty() && !busy).clicked() {
                                                actions.push(Act::Publish);
                                            }
                                        });
                                    }
                                    Workbench::Skeleton => {
                                        let ready = retarget.as_ref().is_some_and(|r| r.mapped_count() > 0)
                                            && retarget_target.is_some();
                                        if ui.add_enabled(retarget.is_some(), egui::Button::new("Auto-map bones")).clicked() {
                                            actions.push(Act::RetargetRemap);
                                        }
                                        if ui
                                            .add_enabled(preview.is_some(), egui::Button::new("Clear import"))
                                            .on_hover_text("Unload the current import and reset the retarget — start over with a fresh model")
                                            .clicked()
                                        {
                                            actions.push(Act::ClearImport);
                                        }
                                        let can_align = retarget.as_ref().is_some_and(|r| {
                                            !r.source_pos.is_empty() && !r.target_pos.is_empty()
                                        });
                                        if ui
                                            .add_enabled(can_align, egui::Button::new("Align by position"))
                                            .on_hover_text("Fill the still-unmapped bones by nearest target bone in 3D space")
                                            .clicked()
                                        {
                                            actions.push(Act::RetargetAlignPos);
                                        }
                                        let can_export = ready && retarget_src_path.is_some();
                                        if ui
                                            .add_enabled(can_export, egui::Button::new("Export faithful character"))
                                            .on_hover_text("Re-pose onto the target skeleton with shipped-format skinning (palette-relative BLENDINDICES + INFO(56) range table) and inject into the target donor block")
                                            .clicked()
                                        {
                                            actions.push(Act::ExportFaithfulCharacter);
                                        }
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            // Publishing is a DANGER verb, not a secondary one — the
                                            // Mods bench styles "Publish patch WAD" the same way.
                                            // It is the commit: everything else on this page is
                                            // reversible, and this one writes a folder an author
                                            // then ships. Rightmost, matching that bench.
                                            if theme::danger_button(ui, "Export Shipment", can_export)
                                                .on_hover_text(
                                                    "Write a buildable Shipment (manifest.yaml + src/) carrying THIS bone map, \
                                                     hand adjustments included — then `qm build` it into a patch WAD",
                                                )
                                                .clicked()
                                            {
                                                actions.push(Act::ExportShipment);
                                            }
                                            if theme::primary_button(ui, "Apply retarget", ready).clicked() {
                                                actions.push(Act::RetargetApply);
                                            }
                                        });
                                    }
                                    // The page itself is the whole surface; the command bar just says
                                    // where the file being edited actually is.
                                    Workbench::Settings => {
                                        let loc = crate::settings::config_path()
                                            .map(|p| p.display().to_string())
                                            .unwrap_or_else(|| "(no config directory)".into());
                                        ui.label(
                                            egui::RichText::new(loc).color(theme::FAINT).small(),
                                        );
                                    }
                                    Workbench::Live => unreachable!("Live has no verb bar"),
                                }
                            });
                        });
                        }

                        // -- SETTINGS page: the navigator lists the sections, the CENTRE holds the selected one.
                        //
                        // The whole form used to live in the navigator, which left this centre panel and the
                        // inspector registered and EMPTY -- two blank panels on the one page with nothing to put
                        // in them. Settings is now shaped like every other page, and the inspector is simply not
                        // registered here (see its `wb != Settings` guard) rather than being drawn blank.
                        // No central panel on Live: the void between its panels is the 3D view, so the
                        // camera keeps the pointer there.
                        if eff == Workbench::Live {
                            let fv = crate::live::frame_view(&mut live_page, ctx.content_rect().size(), root.available_rect_before_wrap());
                            crate::live::floats(ctx, &mut live_page, &index.names, fv);
                        }
                        if wb == Workbench::Settings {
                            egui::CentralPanel::default()
                                .frame(
                                    egui::Frame::NONE
                                        .fill(theme::G0)
                                        .inner_margin(egui::Margin::symmetric(22, 18)),
                                )
                                .show(root, |ui| {
                                    ui.label(theme::disp_text(settings_section.label().to_uppercase(), egui::TextStyle::Heading, theme::TX));
                                    ui.add_space(12.0);
                                    theme::scroll_vertical().auto_shrink([false, false]).show(ui, |ui| {

                                    // Tail of a path — the part that identifies it. The full string is
                                    // always one hover away, so the chip never has to carry 80 characters.
                                    let tail = |p: &std::path::Path| -> String {
                                        let n: Vec<_> = p.components().rev().take(2).collect();
                                        n.iter()
                                            .rev()
                                            .map(|c| c.as_os_str().to_string_lossy())
                                            .collect::<Vec<_>>()
                                            .join("/")
                                    };
                                    // A path row: green when the user set it, neutral when it was found
                                    // by the fallback chain. State is the fill, not a sentence.
                                    let path_chip = |ui: &mut egui::Ui, set: bool, text: &str, hover: &str| {
                                        let (fill, bord) = if set {
                                            (theme::GOOD_SOFT, theme::GOOD_DK)
                                        } else {
                                            (theme::G2, theme::LINE)
                                        };
                                        theme::row_chip(ui, fill, bord, |ui| {
                                            ui.label(
                                                egui::RichText::new(text)
                                                    .monospace()
                                                    .color(if set { theme::TX } else { theme::DIM }),
                                            );
                                        })
                                        .on_hover_text(hover);
                                    };
                                        match settings_section {
                                            SettingsSection::Game | SettingsSection::Data => {
                                                // ── Game archive / Reference data: the chain's rows, what it
                                                // opened, and the buttons that change a source. A change marks
                                                // the chains dirty; the top of the next frame re-resolves them
                                                // and reloads in place. ──
                                                use crate::settingspage::Act as SAct;
                                                let which = if settings_section == SettingsSection::Game { Which::Game } else { Which::Data };
                                                let failed = matches!(&boot_fail, Some((f, _)) if *f == which);
                                                let auto_patch_path = std::path::Path::new(&wadpath).with_file_name("vz-patch.wad");
                                                let sacts = {
                                                    let (chain, saved_set) = match which {
                                                        Which::Game => (&game_chain, cfg.wad_path.is_some()),
                                                        Which::Data => (&data_chain, cfg.data_dir.is_some()),
                                                    };
                                                    let (opened, opened_badge) = match which {
                                                        Which::Game if !wadpath.is_empty() => {
                                                            // The file names, as the board has them: the full
                                                            // path is the chain row above (and its hover).
                                                            let name = |p: &str| {
                                                                std::path::Path::new(p)
                                                                    .file_name()
                                                                    .map(|n| n.to_string_lossy().into_owned())
                                                                    .unwrap_or_else(|| p.to_string())
                                                            };
                                                            let mut rows: Vec<(&'static str, String, bool)> = vec![("base", name(&wadpath), false)];
                                                            if overlays.is_empty() {
                                                                rows.push(("overlay", "none".into(), false));
                                                            }
                                                            for o in &overlays {
                                                                let how = if std::path::Path::new(o) == auto_patch_path { "found beside it" } else { "--overlay" };
                                                                rows.push(("overlay", format!("{} · {how}", name(o)), false));
                                                            }
                                                            // The game's other WADs, read for Inspect beside the stack.
                                                            for (file, got) in &w.side_report {
                                                                rows.push(match got {
                                                                    SideWad::Opened(p) => ("also read", name(p), false),
                                                                    SideWad::Absent => ("also read", format!("{file} · not present"), false),
                                                                    SideWad::Unreadable(e) => ("also read", format!("{file} · unreadable: {e}"), true),
                                                                });
                                                            }
                                                            rows.push((
                                                                "catalog",
                                                                format!("{} models · {} textures", commafy(index.models().len()), commafy(index.textures().len())),
                                                                false,
                                                            ));
                                                            (rows, Some(format!("{} models", commafy(index.models().len()))))
                                                        }
                                                        Which::Data => match &loaded_data {
                                                            Some(h) => (
                                                                vec![
                                                                    ("bundle", h.display().to_string(), false),
                                                                    ("names", commafy(index.names.len()), false),
                                                                    ("Lua scripts", commafy(lua_corpus.len()), false),
                                                                ],
                                                                Some(format!("{} names", commafy(index.names.len()))),
                                                            ),
                                                            None => (Vec::new(), None),
                                                        },
                                                        Which::Game => (Vec::new(), None),
                                                    };
                                                    crate::settingspage::section(
                                                        ui,
                                                        &crate::settingspage::View {
                                                            which,
                                                            chain,
                                                            failed,
                                                            opened,
                                                            opened_badge,
                                                            saved_set,
                                                            downloading: fetch_rx.is_some().then_some(fetch_msg.as_str()),
                                                        },
                                                    )
                                                };
                                                let in_use = match which {
                                                    Which::Game => game_chain.in_use().map(|p| p.to_path_buf()),
                                                    Which::Data => data_chain.in_use().map(|p| p.to_path_buf()),
                                                };
                                                for a in sacts {
                                                    match a {
                                                        // Checked before it is kept, for the same reason the
                                                        // chain checks it: a remembered bad path fails at the
                                                        // NEXT launch, far from the click that caused it.
                                                        SAct::Choose(w) | SAct::RunOnly(w) => {
                                                            let picked = match w {
                                                                Which::Game => crate::settings::pick_wad(),
                                                                Which::Data => crate::settings::pick_data_dir(),
                                                            };
                                                            let Some(p) = picked else { continue };
                                                            let checked = match w {
                                                                Which::Game => crate::settings::check_wad(&p).map_err(|e| format!("Not a game archive: {e}")),
                                                                Which::Data => crate::settings::check_data_dir(&p),
                                                            };
                                                            cfg_note = Some(match checked {
                                                                Err(e) => Err(e),
                                                                Ok(desc) if matches!(a, SAct::RunOnly(_)) => {
                                                                    match w {
                                                                        Which::Game => crate::chains::set_run_wad(p.clone()),
                                                                        Which::Data => crate::chains::set_run_data(p.clone()),
                                                                    }
                                                                    chains_dirty = true;
                                                                    Ok(format!("Using {} for this run ({desc}); nothing saved.", p.display()))
                                                                }
                                                                Ok(desc) => {
                                                                    match w {
                                                                        Which::Game => cfg.wad_path = Some(p),
                                                                        Which::Data => cfg.data_dir = Some(p),
                                                                    }
                                                                    chains_dirty = true;
                                                                    match cfg.save() {
                                                                        Err(e) => Err(format!("Could not save: {e}")),
                                                                        Ok(f) => {
                                                                            // Saved is step 3: a broken step above it still
                                                                            // stops the chain, and "saved" alone would read
                                                                            // as fixed while the section stays red.
                                                                            let now = match w {
                                                                                Which::Game => crate::chains::game(opts.wad_flag.as_deref()),
                                                                                Which::Data => crate::chains::data(),
                                                                            };
                                                                            match now.blocker() {
                                                                                Some(b) => Err(format!(
                                                                                    "Saved to {}, but {} above it is still broken, so it is not used. Use \u{201c}Use for this run only\u{2026}\u{201d}, or fix {}.",
                                                                                    f.display(),
                                                                                    b.label,
                                                                                    b.label
                                                                                )),
                                                                                None => Ok(format!("Saved to {} ({desc}).", f.display())),
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            });
                                                        }
                                                        SAct::ClearSaved(_) | SAct::SaveRunPath(_) => {
                                                            if crate::settingspage::edit_saved(&mut cfg, a, in_use.as_deref()) {
                                                                chains_dirty = true;
                                                                cfg_note = Some(
                                                                    cfg.save()
                                                                        .map(|f| format!("Saved to {}.", f.display()))
                                                                        .map_err(|e| format!("Could not save: {e}")),
                                                                );
                                                            }
                                                        }
                                                        // Fetch the pinned release's bundle into the download
                                                        // cache (`fetch::installed_dir`), replacing the copy
                                                        // there. The boot thread runs the same install when
                                                        // nothing is set and nothing is found.
                                                        SAct::Download => {
                                                            let (tx, rx) = std::sync::mpsc::channel();
                                                            fetch_rx = Some(rx);
                                                            fetch_msg = "starting…".into();
                                                            cfg_note = None;
                                                            std::thread::spawn(move || {
                                                                crate::fetch::download(|e| {
                                                                    let _ = tx.send(e);
                                                                });
                                                            });
                                                        }
                                                        SAct::Reveal(w) => {
                                                            let dir = match (w, in_use.as_deref()) {
                                                                (Which::Game, Some(p)) => p.parent().map(|d| d.to_path_buf()),
                                                                (Which::Data, Some(p)) => Some(p.to_path_buf()),
                                                                (_, None) => None,
                                                            };
                                                            if let Some(d) = dir {
                                                                if let Err(e) = crate::quartermaster::open_in_os(&d) {
                                                                    cfg_note = Some(Err(format!("Could not open {}: {e}", d.display())));
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            SettingsSection::Shipments => {
                                                // Where a built Shipment is handed to Modkit. Deliberately NOT
                                                // configurable: a folder both apps agree on IS the integration, and a
                                                // per-app override is how two tools end up disagreeing about where the
                                                // work went.
                                                theme::section(ui, "Shipments library", None, true, |ui| {
                                                    match crate::quartermaster::shipments_library() {
                                                        Some(p) => {
                                                            let exists = p.is_dir();
                                                            path_chip(
                                                                ui,
                                                                exists,
                                                                &tail(&p),
                                                                &format!(
                                                                    "{}\n\n{}",
                                                                    p.display(),
                                                                    if exists {
                                                                        "Build, then Send to Modkit, drops a copy here."
                                                                    } else {
                                                                        "Created on the first Send to Modkit."
                                                                    }
                                                                ),
                                                            );
                                                            if ui.add_enabled(exists, egui::Button::new("Reveal")).clicked() {
                                                                let _ = crate::quartermaster::open_in_os(&p);
                                                            }
                                                        }
                                                        None => {
                                                            ui.label(
                                                                egui::RichText::new(
                                                                    "No home directory to place the library in.",
                                                                ).small()
                                                                .color(theme::BAD),
                                                            );
                                                        }
                                                    }
                                                });
                                            }
                                            SettingsSection::Depot => {
                                                // The one folder every Depot item lives in (depot.md D4).
                                                // Chosen, never discovered: a guessed folder would scatter a
                                                // modder's drafts somewhere they did not pick.
                                                theme::section(ui, "Depot workspace", None, true, |ui| {
                                                    ui.label(
                                                        egui::RichText::new(
                                                            "One folder holds every Depot item, Draft and Ready. An item is a folder; Copy to Shipment copies its files into a Shipment's src/.",
                                                        )
                                                        .color(theme::DIM),
                                                    );
                                                    ui.add_space(6.0);
                                                    match (&cfg.depot_dir, &depot_page.ws) {
                                                        (None, _) => {
                                                            theme::status_dot(ui, "Not set", theme::BRASS_DK);
                                                        }
                                                        (Some(p), Some(Ok(ws))) => {
                                                            ui.horizontal(|ui| {
                                                                theme::status_dot(ui, "Found", theme::GOOD);
                                                                ui.label(egui::RichText::new(p.display().to_string()).monospace().color(theme::TX));
                                                            });
                                                            theme::kv(
                                                                ui,
                                                                "items",
                                                                egui::RichText::new(format!(
                                                                    "{} \u{b7} {} draft \u{b7} {} ready",
                                                                    ws.items.len(),
                                                                    ws.count(crate::depot::State::Draft),
                                                                    ws.count(crate::depot::State::Ready)
                                                                )),
                                                            );
                                                            let folders: Vec<&str> = ws.folders.iter().map(|(f, _)| f.as_str()).collect();
                                                            theme::kv(
                                                                ui,
                                                                "folders",
                                                                egui::RichText::new(if folders.is_empty() { "none".to_string() } else { folders.join(", ") }),
                                                            );
                                                        }
                                                        (Some(p), Some(Err(e))) => {
                                                            ui.horizontal(|ui| {
                                                                theme::status_dot(ui, "Not found", theme::BAD);
                                                                ui.label(egui::RichText::new(p.display().to_string()).monospace().color(theme::TX));
                                                            });
                                                            ui.label(egui::RichText::new(e).small().color(theme::BAD));
                                                        }
                                                        (Some(p), None) => {
                                                            ui.label(egui::RichText::new(p.display().to_string()).monospace().color(theme::TX));
                                                        }
                                                    }
                                                    theme::kv(ui, "saved in", egui::RichText::new("settings.json"));
                                                    ui.add_space(6.0);
                                                    ui.horizontal(|ui| {
                                                        if ui.button("Choose folder\u{2026}").clicked() {
                                                            if let Some(note) = choose_depot_dir(&mut cfg) {
                                                                cfg_note = Some(note);
                                                            }
                                                        }
                                                        let found = matches!(&depot_page.ws, Some(Ok(_)));
                                                        if ui.add_enabled(found, egui::Button::new("Reveal folder")).clicked() {
                                                            if let Some(p) = &cfg.depot_dir {
                                                                if let Err(e) = crate::quartermaster::open_in_os(p) {
                                                                    cfg_note = Some(Err(format!("Could not open {}: {e}", p.display())));
                                                                }
                                                            }
                                                        }
                                                    });
                                                });
                                                theme::section(ui, "One item on disk", None, true, |ui| {
                                                    theme::code_block(
                                                        ui,
                                                        "<workspace>/\n  missions/\n    gurcon002_spawn_lists/\n      item.yaml\n      src/\n        gurcon002_spawn_lists.lua",
                                                    );
                                                    ui.add_space(4.0);
                                                    theme::code_block(
                                                        ui,
                                                        "# item.yaml\nstate: draft\ncontributions:\n  - kind: patch_lua\n    target: gurcon002\n    append: src/gurcon002_spawn_lists.lua",
                                                    );
                                                    ui.add_space(4.0);
                                                    ui.label(
                                                        egui::RichText::new(
                                                            "The contributions list is the manifest's own form, so a copy adds those entries to the Shipment's manifest.yaml unchanged.",
                                                        )
                                                        .small()
                                                        .color(theme::DIM),
                                                    );
                                                });
                                            }
                                            SettingsSection::Shortcuts => {
                                                // Written down because they were otherwise discoverable only by pressing
                                                // keys: the verb bar names a few, and the rest live in a `match code`
                                                // nobody outside this file reads.
                                                theme::section(ui, "Keys", None, true, |ui| {
                                                    for (k, what) in SHORTCUTS {
                                                        theme::kv(ui, what, egui::RichText::new(*k));
                                                    }
                                                });
                                            }
                                            SettingsSection::About => {
                                                theme::section(ui, "Build", None, true, |ui| {
                                                    theme::kv(ui, "workshop", egui::RichText::new(env!("CARGO_PKG_VERSION")));
                                                });
                                                // Plan 02: "Show the resolved stack, do not just resolve it." Which
                                                // install was actually read sits behind a large share of this project own
                                                // trap reports, and it was visible only on the Shipment page.
                                                theme::section(
                                                    ui,
                                                    "Resolved stack",
                                                    Some(&format!("{} wad(s)", qm_stack.len())),
                                                    true,
                                                    |ui| {
                                                        if qm_stack.is_empty() {
                                                            ui.label(
                                                                egui::RichText::new("No game configured.").small()
                                                                    .color(theme::BAD),
                                                            );
                                                        }
                                                        for (i, w) in qm_stack.iter().enumerate() {
                                                            theme::kv(
                                                                ui,
                                                                if i == 0 { "base" } else { "overlay" },
                                                                egui::RichText::new(w.as_str()),
                                                            );
                                                        }
                                                    },
                                                );
                                                theme::section(
                                                    ui,
                                                    "Reference data",
                                                    Some(&format!("{} names", index.names.len())),
                                                    true,
                                                    |ui| {
                                                        theme::kv(
                                                            ui,
                                                            "bundle",
                                                            egui::RichText::new(
                                                                crate::index::data_home()
                                                                    .map(|h| h.display().to_string())
                                                                    .unwrap_or_else(|e| e),
                                                            ),
                                                        );
                                                        theme::kv(ui, "models", egui::RichText::new(commafy(index.models().len())));
                                                        theme::kv(ui, "textures", egui::RichText::new(commafy(index.textures().len())));
                                                    },
                                                );
                                                theme::section(ui, "Config file", None, true, |ui| {
                                                    theme::kv(
                                                        ui,
                                                        "settings.json",
                                                        egui::RichText::new(
                                                            crate::settings::config_path()
                                                                .map(|p| p.display().to_string())
                                                                .unwrap_or_else(|| "(no config directory)".into()),
                                                        ),
                                                    );
                                                });
                                            }
                                        }
                                    // Outcome of the last action — one line, only when there IS one.
                                    if let Some(note) = &cfg_note {
                                        let (col, text) = match note {
                                            Ok(m) => (theme::GOOD, m.as_str()),
                                            Err(m) => (theme::BAD, m.as_str()),
                                        };
                                        theme::status_dot(ui, text, col);
                                    }
                                    });
                                });
                        }

                        // ── QUARTERMASTER main content: the selected contribution, in full. A
                        // CentralPanel rather than the 3D viewport, because a Shipment is read, not
                        // orbited. Added last so the side panels have already claimed their space.
                        if wb == Workbench::Quartermaster {
                            qm_acts.extend(crate::quartermaster::center(root, &qm, crate::kindform::Sources { index: Some(&index), corpus: &lua_corpus, names: qm_names.as_ref(), levels: &levels }));
                        }
                        // Saves owns its own centre too: a composed card (hero preview + at-a-glance
                        // HUD + progression grid), not the 3D viewport (see `has_viewport`).
                        // The Depot's centre is its item browser, not the 3D viewport.
                        if wb == Workbench::Depot {
                            depot_acts.extend(crate::depotpage::center(root, &depot_page, crate::kindform::Sources { index: Some(&index), corpus: &lua_corpus, names: qm_names.as_ref(), levels: &levels }));
                            depot_acts.extend(crate::depotpage::windows(ctx, &depot_page));
                            depot_acts.extend(crate::depotpage::drops(ctx, &depot_page));
                        }
                        // The Level page's map takes the centre in place of the 3D view.
                        if wb == Workbench::Level && level_page.board == crate::levelpage::Board::States {
                            level_acts.extend(crate::levelstates::center(root, &level_page, &mut level_states_ui));
                        }
                        if wb == Workbench::Level {
                            for a in crate::leveldraft::name_prompt(ctx, &mut level_draft_ui) {
                                level_acts.push(crate::levelpage::LevelAct::Draft(a));
                            }
                        }
                        if wb == Workbench::Level && level_page.board == crate::levelpage::Board::Draft {
                            let draft_wads: Vec<PathBuf> = qm_stack.iter().map(PathBuf::from).collect();
                            for a in crate::leveldraft::center(root, &level_draft, cfg.depot_dir.as_deref(), &draft_wads, &mut level_draft_ui) {
                                level_acts.push(crate::levelpage::LevelAct::Draft(a));
                            }
                        }
                        if wb == Workbench::Level && level_page.board == crate::levelpage::Board::Checks {
                            if level_page.map().is_none() {
                                ctx.request_repaint();
                            }
                            level_acts.extend(crate::levelchecks::center(root, &level_page));
                        }
                        if wb == Workbench::Level && level_page.board == crate::levelpage::Board::Compare {
                            level_compare_ui.poll();
                            if level_compare_ui.is_reading() {
                                ctx.request_repaint();
                            }
                            for a in crate::levelcompare::center(root, &level_page, &mut level_compare_ui) {
                                match a {
                                    crate::levelcompare::CompareAct::Level(l) => level_acts.push(l),
                                    crate::levelcompare::CompareAct::Run(x, y) => level_acts.push(crate::levelpage::LevelAct::Compare(x, y)),
                                }
                            }
                        }
                        if wb == Workbench::Level && level_page.board == crate::levelpage::Board::World && level_page.map_ui.mode.flat() {
                            let open = layer_view.as_ref().map(|v| v.hash);
                            let bounds = level_page.layer_bounds(open);
                            let read = level_page.map_progress();
                            let (shown, hidden) = (crate::levelpage::shown_layers(&level_page), level_page.hidden.clone());
                            let colors = crate::levelpage::layer_colors(&level_page);
                            let color = |h: u32| colors.get(&h).copied().unwrap_or(theme::DIM);
                            let plan = crate::levelmap::Plan { on: &shown, hidden: &hidden, color: &color, open };
                            let (map, view, density) = level_page.map_view();
                            let acts = crate::levelmap::center(root, map, read, view, density, bounds, &plan);
                            level_acts.extend(acts.into_iter().map(crate::levelpage::LevelAct::Map));
                        }
                        if wb == Workbench::Saves {
                            saves_acts.extend(crate::saves::center(root, &saves));
                            // Floating windows: the Inspect view and the delete confirmation.
                            saves_acts.extend(crate::saves::windows(ctx, &saves));
                        }

                        // ── MISSIONS main content: the Blueprint-style node canvas. Takes the
                        // full centre, not a viewport pass, so the dot-grid and node cards sit
                        // where the 3D would.
                        if wb == Workbench::Domain(crate::domain::Domain::Missions) {
                            missions_acts.extend(crate::missions::center(root, &missions_panel, &debugger));
                        }
                        // ── AUDIO main content: the clip table, not the 3D viewport.
                        let audio_tab = wb == Workbench::Inspect && kind == Kind::Audio;
                        if audio_tab {
                            let playing = vo_player.as_ref().and_then(|p| p.status());
                            audio_acts.extend(crate::audiopage::center(root, &audio_page, playing));
                        }
                        // ── TEXT main content: an open string table, every language side by side, or
                        // an open font's pages.
                        let text_tab = wb == Workbench::Inspect
                            && kind == Kind::Text
                            && (text_page.table.is_some() || text_page.font.is_some());
                        if text_tab {
                            if text_page.font.is_some() {
                                text_acts.extend(crate::textpage::font_center(root, &mut text_page));
                            } else {
                                text_acts.extend(crate::textpage::center(root, &text_page));
                            }
                        }

                        // ── VIEWPORT HUD: status chips over the 3D (the panels are all placed now, so
                        // the root's `available_rect_before_wrap` is the viewport region). Non-interactable so the camera drag
                        // works underneath. ──
                        //
                        // Suppressed on every page that does NOT own the viewport — there is no 3D
                        // under those, so the chips would sit on top of the page's own content
                        // rather than over a scene. Asked as a question about the workbench rather
                        // than as `!= Quartermaster`, which silently stopped being the whole answer
                        // the moment Settings also took the centre.
                        // The UI tab with a movie open: it plays in the centre.
                        let movie_tab = eff == Workbench::Inspect && kind == Kind::UiGfx && movie_view.is_some();
                        if movie_tab {
                            if let Some(v) = &mut movie_view {
                                movie_acts.extend(crate::movieview::center(root, v));
                            }
                        }
                        // ── DRIVING: the systems bar over the viewport and the bench under it.
                        if wb == Workbench::Domain(crate::domain::Domain::Driving) && tex_view.is_none() {
                            driving_acts.extend(crate::drivingpage::center(root, &driving_page));
                        }
                        // ── LEVEL: the open layer's entity table under the 3D view, its height by drag.
                        if wb == Workbench::Level && level_page.board == crate::levelpage::Board::World && !level_page.map_ui.mode.flat() {
                            if let Some(v) = &mut layer_view {
                                crate::gui::held_side_panel(
                                    root,
                                    crate::gui::Side::Bottom,
                                    "level_entities",
                                    egui::Rangef::new(120.0, 600.0),
                                    &mut level_table_height,
                                    egui::Frame::NONE.fill(theme::G1).inner_margin(egui::Margin::symmetric(12, 0)),
                                    |ui| layer_acts.extend(crate::layerview::entity_table(ui, v)),
                                );
                            }
                        }
                        let vp = root.available_rect_before_wrap();
                        driving_vp = (wb == Workbench::Domain(crate::domain::Domain::Driving) && driving_page.has_systems()).then_some(vp);
                        layer_screen = ctx.content_rect().size();
                        if let (Some(vp), None) = (driving_vp, &tex_view) {
                            // The frame's own projection: the orbit camera, its centre moved to the
                            // middle of what the page leaves the model.
                            let eye = cam_target - dir_from(cam_yaw, cam_pitch) * cam_dist;
                            let aspect = layer_screen.x / layer_screen.y.max(1.0);
                            let proj = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0))
                                * crate::live_cam::off_axis(aspect, 0.05, 40000.0, crate::live_cam::centre_shift(layer_screen, vp))
                                * Mat4::look_at_lh(eye, cam_target, Vec3::Y);
                            driving_acts.extend(crate::drivingpage::viewport(ctx, &driving_page, proj, layer_screen, vp));
                        }
                        // A Depot item that edits a model (a collision swap) gives the centre to the
                        // viewport, as Inspect does.
                        let depot_viewport = eff == Workbench::Depot && depot_page.viewport_item().is_some();
                        let level_map = wb == Workbench::Level && (level_page.board != crate::levelpage::Board::World || level_page.map_ui.mode.flat());
                        if level_state_3d {
                            let note = if level_on_base {
                                level_world.note()
                            } else {
                                Some("The 3D view of a world state reads the base game's level; this level has its own archive".to_string())
                            };
                            if let Some(n) = note {
                                let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::NULL.with("level_world_note")));
                                p.text(vp.center(), egui::Align2::CENTER_CENTER, n, theme::font(&egui::TextStyle::Body), theme::DIM);
                                ctx.request_repaint();
                            }
                        }
                        let shows_viewport = (eff.has_viewport() && !level_map) || depot_viewport;
                        if let (Some(v), None) = (&layer_view, &tex_view) {
                            if eff.has_viewport() && !level_map && wb != Workbench::Settings && !audio_tab && !text_tab && !movie_tab {
                                let eye = cam_target - dir_from(cam_yaw, cam_pitch) * cam_dist;
                                let aspect = layer_screen.x / layer_screen.y.max(1.0);
                                crate::layerview::overlay(ctx, v, &level_show, crate::layerview::view_proj(eye, cam_target, aspect), vp);
                                for b in &layer_beside {
                                    crate::layerview::overlay(ctx, b, &level_show, crate::layerview::view_proj(eye, cam_target, aspect), vp);
                                }
                            }
                        }
                        if let (Some(v), None, true) = (&mut layer_view, &tex_view, wb == Workbench::Level && !level_map) {
                            let eye = cam_target - dir_from(cam_yaw, cam_pitch) * cam_dist;
                            let aspect = layer_screen.x / layer_screen.y.max(1.0);
                            if let Some(a) = crate::layerview::gizmo(ctx, v, crate::layerview::view_proj(eye, cam_target, aspect), vp, level_tool) {
                                layer_acts.push(a);
                            }
                        }
                        if let (true, Some(d)) = (depot_viewport, &depot_layer) {
                            let eye = cam_target - dir_from(cam_yaw, cam_pitch) * cam_dist;
                            let aspect = layer_screen.x / layer_screen.y.max(1.0);
                            let proj = crate::layerview::view_proj(eye, cam_target, aspect);
                            crate::layerview::overlay(ctx, &d.view, &crate::layerview::Show::default(), proj, vp);
                            crate::depotworld::marks(ctx, &d.view, &d.shown, proj, vp);
                        }
                        if let (true, Some(v)) = (depot_viewport && depot_terrain.is_some(), depot_page.terrain_view()) {
                            crate::depotworld::terrain_label(ctx, &v, vp);
                        }
                        if let (true, Some(v)) = (depot_viewport && depot_tiny.is_some(), depot_page.stand_in_view()) {
                            crate::depottiny::label(ctx, &v, vp);
                        }
                        if depot_viewport {
                            let eye = cam_target - dir_from(cam_yaw, cam_pitch) * cam_dist;
                            let aspect = layer_screen.x / layer_screen.y.max(1.0);
                            depot_acts.extend(crate::depotpage::viewport(
                                ctx,
                                &depot_page,
                                crate::layerview::view_proj(eye, cam_target, aspect),
                                vp,
                                qm_names.as_ref(),
                            ));
                        }
                        if shows_viewport && wb != Workbench::Settings && !audio_tab && !text_tab && !movie_tab {
                        egui::Area::new(egui::Id::unique("vp_hud"))
                            .fixed_pos(vp.left_top() + egui::vec2(14.0, 12.0))
                            .interactable(false)
                            .show(ctx, |ui| {
                                ui.horizontal(|ui| {
                                    theme::chip(ui, "Orbit", true, Some(theme::BRASS));
                                    let loading = if depot_viewport { depot_layer.as_ref().map(|d| &d.view) } else { layer_view.as_ref() };
                                    if let Some(v) = loading.filter(|v| v.is_loading()) {
                                        let (done, all) = v.progress();
                                        theme::chip(ui, &format!("loading {done}/{all}"), false, None);
                                    }
                                    let shown = if depot_viewport { &depot_preview } else { &preview };
                                    let playing_item = depot_anim.as_ref().filter(|a| depot_viewport && shown.as_ref().is_some_and(|p| p.hash == a.hero));
                                    if let Some(a) = playing_item {
                                        let clip = format!("{}{} \u{b7} {:.2}/{:.2} s", if a.playing { "▶ " } else { "" }, a.label, a.time, a.duration());
                                        theme::chip(ui, &clip, false, None);
                                    } else if let Some(p) = shown {
                                        // Clip position — name (or bind pose) + n/total + play state.
                                        let n = p.clip_catalog.len();
                                        let clip = if n == 0 {
                                            "no clips".to_string()
                                        } else if let Some(ci) = p.cur_clip {
                                            let raw = p.clip_catalog[ci]
                                                .name
                                                .clone()
                                                .unwrap_or_else(|| format!("clip {}", ci + 1));
                                            let short: String = raw.chars().take(18).collect();
                                            format!(
                                                "{}{} · {}/{}",
                                                if p.playing { "▶ " } else { "" },
                                                short,
                                                ci + 1,
                                                n
                                            )
                                        } else {
                                            format!("bind pose · {n} clips")
                                        };
                                        theme::chip(ui, &clip, false, None);
                                    }
                                });
                            });
                        // Bone/hardpoint marker legend (top-right). Node/hardpoint markers are a
                        // Mods-workbench tool; the pinned-bone glow is the Inspect skeleton view.
                        let hp_legend = eff == Workbench::Mods && show_hardpoints;
                        let node_legend = eff == Workbench::Mods && show_nodes;
                        if hp_legend || node_legend || sel_bone.is_some() {
                            egui::Area::new(egui::Id::unique("vp_legend"))
                                .fixed_pos(vp.right_top() + egui::vec2(-166.0, 12.0))
                                .interactable(false)
                                .show(ctx, |ui| {
                                    egui::Frame::NONE
                                        .fill(egui::Color32::from_rgba_unmultiplied(14, 16, 20, 205))
                                        .corner_radius(egui::CornerRadius::same(5))
                                        .inner_margin(egui::Margin::symmetric(10, 8))
                                        .apply_stroke_and_expansion_without_layout_shift(egui::Stroke::new(1.0, theme::LINE), 0.0)
                                        .show(ui, |ui| {
                                            ui.spacing_mut().item_spacing.y = 5.0;
                                            let dot = |ui: &mut egui::Ui, c: egui::Color32, t: &str| {
                                                ui.horizontal(|ui| {
                                                    let (r, _) = ui.allocate_exact_size(
                                                        egui::vec2(8.0, 8.0),
                                                        egui::Sense::hover(),
                                                    );
                                                    ui.painter().rect_filled(
                                                        r,
                                                        egui::CornerRadius::same(1),
                                                        c,
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(t).small()
                                                            .color(theme::DIM),
                                                    );
                                                });
                                            };
                                            if hp_legend {
                                                dot(ui, egui::Color32::from_rgb(255, 217, 38), "seat / entry");
                                                dot(ui, egui::Color32::from_rgb(51, 153, 255), "hardpoint");
                                            }
                                            if node_legend {
                                                dot(ui, egui::Color32::from_rgb(77, 255, 115), "attach node");
                                                dot(ui, egui::Color32::from_rgb(153, 153, 179), "structural");
                                            }
                                            if sel_bone.is_some() {
                                                dot(ui, egui::Color32::from_rgb(90, 230, 255), "pinned bone");
                                            }
                                        });
                                });
                        }

                        // ── The hero picker: every model, those whose skeleton holds the most of the
                        // bones it is chosen for first.
                        if let Some(hp) = &mut hero_picker {
                            let mut open = true;
                            egui::Window::new("Choose the hero")
                                .id(egui::Id::unique("hero_picker"))
                                .open(&mut open)
                                .default_size(theme::window_size(480.0, 540.0))
                                .resizable(true)
                                .show(ctx, |ui| {
                                    ui.label(egui::RichText::new(format!("The model {} plays on, kept across tabs and launches.", hp.what)).color(theme::DIM));
                                    if !hp.want.is_empty() {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "Models whose skeleton holds the most of its {} bones come first; one holding none cannot be chosen.",
                                                hp.want.len()
                                            ))
                                            .small()
                                            .color(theme::DIM),
                                        );
                                    }
                                    ui.add(egui::TextEdit::singleline(&mut hp.filter).hint_text("filter models").margin(theme::TEXT_EDIT_MARGIN).desired_width(f32::INFINITY));
                                    ui.add_space(4.0);
                                    if !hp.want.is_empty() && skeletons.is_none() {
                                        match &skel_error {
                                            Some(e) => {
                                                ui.label(egui::RichText::new(format!("The skeletons did not read: {e}")).color(theme::BAD));
                                            }
                                            None => {
                                                ui.horizontal(|ui| {
                                                    ui.add(egui::Spinner::new());
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "Reading every model's skeleton\u{2026} {:.0}% {}",
                                                            skel_progress.0 * 100.0,
                                                            skel_progress.1
                                                        ))
                                                        .color(theme::FAINT),
                                                    );
                                                });
                                            }
                                        }
                                        return;
                                    }
                                    let needle = hp.filter.trim().to_lowercase();
                                    let models = index.models();
                                    let mut rows: Vec<(usize, Option<usize>)> = models
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, r)| needle.is_empty() || r.label().to_lowercase().contains(&needle))
                                        .map(|(i, r)| (i, skeletons.as_ref().filter(|_| !hp.want.is_empty()).and_then(|s| s.coverage(r.hash, &hp.want))))
                                        .collect();
                                    rows.sort_by(|a, b| {
                                        b.1.unwrap_or(0)
                                            .cmp(&a.1.unwrap_or(0))
                                            .then_with(|| models[a.0].label().to_lowercase().cmp(&models[b.0].label().to_lowercase()))
                                    });
                                    let row_h = 20.0;
                                    theme::scroll_vertical().auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, range| {
                                        for &(mi, cov) in &rows[range] {
                                            let r = &models[mi];
                                            let fits = hp.want.is_empty() || cov.unwrap_or(0) > 0;
                                            let on = hero.as_ref().is_some_and(|h| h.hash == r.hash && h.label == r.label());
                                            let text = match cov {
                                                Some(n) if !hp.want.is_empty() => format!("{}   {n}/{} bones", r.label(), hp.want.len()),
                                                _ => r.label(),
                                            };
                                            let col = if fits { theme::TX } else { theme::FAINT };
                                            if ui.selectable_label(on, egui::RichText::new(text).color(col)).clicked() {
                                                actions.push(Act::SetHero(r.hash, r.label()));
                                            }
                                        }
                                    });
                                });
                            if !open {
                                actions.push(Act::HeroClose);
                            }
                        }
                        if let Some(tv) = &tex_view {
                            egui::Window::new("Texture")
                                .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -48.0])
                                .auto_sized()
                                .max_width(theme::FIT_WINDOW_W)
                                .collapsible(false)
                                .show(ctx, |ui| {
                                    ui.label(format!(
                                        "{}  [{}/{}]  {}",
                                        tv.labels[tv.idx],
                                        tv.idx + 1,
                                        tv.hashes.len(),
                                        tv.info
                                    ));
                                    // A texture more than one WAD holds: every copy, the one shown
                                    // marked, a copy whose bytes differ from the first said so.
                                    if tv.copies.len() > 1 {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(egui::RichText::new("copies").color(theme::FAINT));
                                            for &(s, differs) in &tv.copies {
                                                let file = std::path::Path::new(w.source_path(s))
                                                    .file_name()
                                                    .map_or_else(|| format!("source {s}"), |f| f.to_string_lossy().into_owned());
                                                let text = if differs { format!("{file} \u{b7} differs") } else { file };
                                                if ui.selectable_label(tv.src == Some(s), text).clicked() {
                                                    actions.push(Act::TexSource(s));
                                                }
                                            }
                                        });
                                    }
                                    ui.horizontal(|ui| {
                                        if ui.button("◀ prev").clicked() {
                                            actions.push(Act::TexNav(-1));
                                        }
                                        if ui.button("next ▶").clicked() {
                                            actions.push(Act::TexNav(1));
                                        }
                                        if ui.button("Close").clicked() {
                                            actions.push(Act::TexClose);
                                        }
                                    });
                                });
                        }
                        // ── LOG: the session's status history. Virtualised the same way the Lua
                        // viewer is, because a long session reaches the 2000-line cap and drawing
                        // every row each frame would be paid on every frame the window is open.
                        if log_open {
                            let mut open = true;
                            egui::Window::new("Log")
                                .id(egui::Id::unique("log_view"))
                                .open(&mut open)
                                .default_size(theme::window_size(720.0, 420.0))
                                .resizable(true)
                                .show(ctx, |ui| {
                                    let errs = log.iter().filter(|l| l.level == LogLevel::Error).count();
                                    let warns = log.iter().filter(|l| l.level == LogLevel::Warn).count();
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(format!("{} lines", log.len()))
                                                .color(theme::DIM).small(),
                                        );
                                        if errs > 0 {
                                            theme::status_dot(ui, &format!("{errs} failed"), theme::BAD);
                                        }
                                        if warns > 0 {
                                            theme::status_dot(ui, &format!("{warns} warned"), theme::BRASS);
                                        }
                                        ui.separator();
                                        // Only Info is hideable. A filter that can suppress a
                                        // failure turns the log into a source of false confidence.
                                        if theme::pill(ui, "info", log_show_info).clicked() {
                                            log_show_info = !log_show_info;
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui.button("Copy all").clicked() {
                                                    let all: String = log
                                                        .iter()
                                                        .map(|l| {
                                                            format!(
                                                                "[{:>8.2}] {} {}\n",
                                                                l.t,
                                                                l.level.tag(),
                                                                l.text
                                                            )
                                                        })
                                                        .collect();
                                                    ui.ctx().copy_text(all);
                                                }
                                            },
                                        );
                                    });
                                    ui.separator();
                                    let rows: Vec<&LogLine> = log
                                        .iter()
                                        .filter(|l| log_show_info || l.level != LogLevel::Info)
                                        .collect();
                                    if rows.is_empty() {
                                        ui.add_space(12.0);
                                        ui.vertical_centered(|ui| {
                                            ui.label(
                                                egui::RichText::new("Nothing logged yet.")
                                                    .color(theme::FAINT),
                                            );
                                        });
                                        return;
                                    }
                                    let h = ui.text_style_height(&egui::TextStyle::Monospace);
                                    theme::scroll_vertical()
                                        .auto_shrink([false, false])
                                        // Newest line is the interesting one, so open at the end.
                                        .stick_to_bottom(true)
                                        .show_rows(ui, h, rows.len(), |ui, range| {
                                            for i in range {
                                                let l = rows[i];
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(format!("{:>8.2}", l.t))
                                                            .monospace()
                                                            .color(theme::FAINT),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(l.level.tag())
                                                            .monospace()
                                                            .color(l.level.colour()),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(&l.text)
                                                            .monospace()
                                                            .color(if l.level == LogLevel::Info {
                                                                theme::TX
                                                            } else {
                                                                l.level.colour()
                                                            }),
                                                    );
                                                });
                                            }
                                        });
                                });
                            log_open = open;
                        }
                        }
                        // The Lua viewer is a floating window and must render on EVERY page — gating
                        // it behind the viewport (above) meant a script opened from Missions / Systems
                        // never appeared. `ctx` is captured from `gui.run`, so it is in scope here.
                        if let Some(v) = &mut lua_view {
                            v.show(ctx);
                        }
                        // Captured here (where `ctx` is in scope) so the reducer below `gui.run`
                        // can hand it to the hero-render helper — the render needs the egui
                        // context to allocate a texture handle, and the reducer owns the
                        // `WadStack` + Panel the render reads from.
                        pending_ctx = Some(ctx.clone());
                    });

                    for act in std::mem::take(&mut qm_acts) {
                        // Switching pages is the app's business, not the panel's — it owns `wb`.
                        // Entering a craft bench FROM a contribution. It now carries the index, so
                        // the bench knows what it is editing and a commit can land back on that
                        // contribution instead of appending a new one. Previously this was a
                        // one-way, index-less page flip — the bench never learned its subject and
                        // there was no route back, which is how a "dissolved" page became a trap.
                        if let crate::quartermaster::Act::Craft(c, at) = act {
                            let bench = bench_page(c);
                            craft_subject = Some(at);

                            // Load the contribution's OWN model and donor into the bench, so it
                            // opens on what you clicked instead of blank. Carrying only the index
                            // told the bench WHICH contribution a commit writes back to; it never
                            // read that contribution to pull its bytes IN. That missing half is why
                            // "Edit rig" / "Conform" landed on an empty page — the bench knew its
                            // subject's identity but had none of its content.
                            match qm.craft_subject(at) {
                                Some(subject) if subject.model.is_file() => {
                                    // The import becomes the pedestal (Conform) / retarget source
                                    // (Rig). `import_file` flips the workbench to Skeleton for a
                                    // rigged model; we re-assert the bench below, after the load.
                                    let s = import_file(
                                        &subject.model, &mut w, &mut scene, (&mut world, world_scope),
                                        &mut imported, &mut preview, &mut cam_target, &mut cam_dist,
                                        &mut retarget, &retarget_target, &mut retarget_src_path,
                                        &mut wb, &mut sel_bone, donor_ref.map(|(h, _)| h), &index, &anim_sel,
                                        &lua_corpus,
                                    );
                                    // The donor is the retarget TARGET (Rig) or the conform HOST
                                    // (Conform), resolved from the manifest name in `craft_subject`.
                                    let donor_note = match (&subject.donor, c) {
                                        (Some((dh, dl)), crate::quartermaster::Craft::Rig) => {
                                            actions.push(Act::RetargetSetTarget(*dh, dl.clone()));
                                            format!("donor {dl}")
                                        }
                                        (Some((dh, dl)), crate::quartermaster::Craft::Conform) => {
                                            mod_donor = Some((*dh, dl.clone()));
                                            format!("donor {dl}")
                                        }
                                        _ => "no donor (auto-pick at build)".into(),
                                    };
                                    // The saved bone map's hand edits are not re-applied yet — the
                                    // import re-derives the auto map — so say the map exists rather
                                    // than imply it was restored.
                                    let map_note = subject
                                        .from
                                        .as_ref()
                                        .map(|f| format!(" · saved map from {f} (re-derived)"))
                                        .unwrap_or_default();
                                    status = format!(
                                        "{} — contributions[{at}]: {s} · {donor_note}{map_note}",
                                        bench.verb()
                                    );
                                }
                                Some(subject) => {
                                    status = format!(
                                        "{} — contributions[{at}]: source model missing at {}",
                                        bench.verb(),
                                        subject.model.display()
                                    );
                                }
                                None => {
                                    status = format!(
                                        "{} — contributions[{at}] carries no model to load",
                                        bench.verb()
                                    );
                                }
                            }
                            // The bench asked for, regardless of what `import_file` set the workbench to.
                            wb = bench;
                            continue;
                        }
                        crate::quartermaster::apply(
                            act,
                            &mut qm,
                            &qm_stack,
                            qm_names.as_ref(),
                            qm_corpus.as_deref(),
                            &mut status,
                        );
                    }
                    // Fold the Missions editor's queued actions back into its panel. The panel
                    // needs the lua corpus so Act::PickMission can parse the picked script in
                    // place; we pass the same slice the rest of the app reads.
                    debugger.set_base_wad(w.labels.first().map(String::as_str));
                    for act in missions_acts.drain(..) {
                        crate::missions::apply(act, &mut missions_panel, &mut debugger, &lua_corpus);
                    }
                    missions_panel.poll(&mut debugger, &lua_corpus);
                    // The Audio page: its acts, its workers, and what it asks of the host.
                    for act in audio_acts.drain(..) {
                        crate::audiopage::apply(act, &mut audio_page);
                    }
                    audio_page.poll();
                    // The Driving page: its acts, and what it asks of the host.
                    for act in driving_acts.drain(..) {
                        match crate::drivingpage::apply(act, &mut driving_page) {
                            Some(crate::drivingpage::Host::Load(hash, label)) => actions.push(Act::LoadModelHash(hash, label)),
                            Some(crate::drivingpage::Host::Contribute(kind)) => actions.push(Act::NewDepotItem(kind, 0, String::new())),
                            Some(crate::drivingpage::Host::Rotors(on)) => actions.push(Act::RotorInput(if on { 1.0 } else { 0.0 })),
                            None => {}
                        }
                    }
                    // The trailer on the hitch: a second model in the preview's world, its origin on
                    // the tractor's hitch node. Kept in step with the page's choice.
                    let want_trailer = (wb == Workbench::Domain(crate::domain::Domain::Driving) && preview.is_some())
                        .then(|| driving_page.trailer_at(&index))
                        .flatten();
                    if driving_trailer.map(|(key, _, _)| key) != want_trailer.map(|(key, _, _)| key) {
                        if let Some((_, old, e)) = driving_trailer.take() {
                            world.despawn(e).ok();
                            scene.forget_entity(world_scope, e);
                            if preview.as_ref().map(|p| p.hash) != Some(old) && donor_ref.map(|(h, _)| h) != Some(old) {
                                scene.unload_model(world_scope, old);
                            }
                        }
                        if let Some((key, model, at)) = want_trailer {
                            let loaded = if scene.has_model(world_scope, model) { Ok(()) } else { load_gpu_only(&mut w, (&mut scene, world_scope), model) };
                            match loaded {
                                Ok(()) => {
                                    let rest = scene.model_rest_palette(world_scope, model);
                                    let e = world.spawn((
                                        Transform { translation: Vec3::from(at), rotation: Quat::IDENTITY, scale: Vec3::ONE },
                                        ModelRef { model },
                                        AnimState::default(),
                                        SkinPalette { mats: rest },
                                    ));
                                    let rs = default_render_state(&mut w, model);
                                    scene.set_entity_render_state(world_scope, e, rs);
                                    driving_trailer = Some((key, model, e));
                                }
                                Err(e) => {
                                    driving_page.trailer_problem = Some(e);
                                    driving_page.trailer = None;
                                }
                            }
                        }
                        // The camera frames what stands on the pedestal now: the tractor, with the
                        // trailer when one is on.
                        if let (Some(p), true) = (&preview, wb == Workbench::Domain(crate::domain::Domain::Driving)) {
                            let mut framed = (p.center, p.radius);
                            if let Some((_, model, e)) = driving_trailer {
                                let at = world.get::<&Transform>(e).map(|t| t.translation).unwrap_or(Vec3::ZERO);
                                if let Some((centre, radius)) = scene.model_bounds(world_scope, model) {
                                    framed = crate::drivingpage::enclosing(framed, (centre + at, radius));
                                }
                            }
                            cam_target = framed.0;
                            cam_dist = (framed.1 * 2.4).clamp(1.5, 15000.0) * crate::drivingpage::framing(layer_screen.y);
                        }
                    }
                    // The exhausts: each exhaust part's effect at its node, while the page's picker is
                    // On. Kept in step with the page's choice, model and template.
                    let want_exhaust = match (&preview, wb == Workbench::Domain(crate::domain::Domain::Driving)) {
                        (Some(p), true) => driving_page.exhausts(&index).map(|list| (p.hash, list)),
                        _ => Ok((0, Vec::new())),
                    };
                    let want_exhaust = want_exhaust.unwrap_or_else(|e| {
                        driving_page.exhaust_problem = Some(e);
                        driving_page.exhaust = false;
                        (0, Vec::new())
                    });
                    if want_exhaust != driving_exhaust {
                        for id in driving_exhaust_ids.drain(..) {
                            scene.fx_remove_effect(id);
                        }
                        let started = (|| -> Result<(), String> {
                            if want_exhaust.1.is_empty() {
                                return Ok(());
                            }
                            ensure_fx_atlas(&mut scene, world_scope, &mut w, &mut vfx_rects, &mut vfx_atlas)?;
                            for x in &want_exhaust.1 {
                                let src = index
                                    .rows(Kind::Effect)
                                    .iter()
                                    .find(|r| r.hash == x.effect && r.type_id == mercs2_formats::types::TYPE_ID_EFFECT)
                                    .map(|r| r.src)
                                    .ok_or_else(|| format!("0x{:08X} is no effect of the open archives", x.effect))?;
                                let source = w.source_mut(src).ok_or("the effect's archive is not open")?;
                                let effect = mercs2_engine::game_world::load_effect(source, x.effect)?
                                    .ok_or_else(|| format!("0x{:08X} is no effect of its archive", x.effect))?;
                                let id = scene.fx_start_effect(world_scope, &effect, x.starter, x.at, true)?;
                                driving_exhaust_ids.push(id);
                                if let Some(e) = scene.fx_effect_mut(id) {
                                    e.sim.set_rotation(x.turn);
                                }
                            }
                            Ok(())
                        })();
                        driving_exhaust = want_exhaust;
                        if let Err(e) = started {
                            for id in driving_exhaust_ids.drain(..) {
                                scene.fx_remove_effect(id);
                            }
                            driving_exhaust = (0, Vec::new());
                            driving_page.exhaust_problem = Some(e);
                            driving_page.exhaust = false;
                        }
                    }
                    for act in text_acts.drain(..) {
                        match act {
                            crate::textpage::Act::Ship(hash, label) => {
                                actions.push(Act::NewDepotItem("edit_stringdb", hash, label));
                            }
                            a => crate::textpage::apply(a, &mut text_page),
                        }
                    }
                    text_page.poll();
                    // The open movie runs while the UI tab shows it.
                    if let Some(v) = &mut movie_view {
                        for act in movie_acts.drain(..) {
                            v.apply(act);
                        }
                        if wb == Workbench::Inspect && kind == Kind::UiGfx {
                            v.tick(dt);
                        }
                    }
                    // Every model's skeleton, for ranking hero candidates.
                    let mut skel_done = false;
                    if let Some(rx) = &skel_rx {
                        loop {
                            match rx.try_recv() {
                                Ok(crate::heroidx::Msg::Progress(f, wad)) => skel_progress = (f, wad),
                                Ok(crate::heroidx::Msg::Done(Ok(s))) => {
                                    skeletons = Some(s);
                                    skel_done = true;
                                    break;
                                }
                                Ok(crate::heroidx::Msg::Done(Err(e))) => {
                                    skel_error = Some(e);
                                    skel_done = true;
                                    break;
                                }
                                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                    skel_error = Some("the skeleton reader stopped".into());
                                    skel_done = true;
                                    break;
                                }
                            }
                        }
                    }
                    if skel_done {
                        skel_rx = None;
                    }
                    if let Some(wave) = audio_page.play.take() {
                        let level_audio = audio_page.level_audio();
                        // Lazily open the record index (English.wad + .pws) and the device on the
                        // first play — both are heavy and most sessions never play audio.
                        if level_audio.is_none() && vo_error.is_none() && vo_stream.is_none() {
                            let data_dir = std::path::Path::new(&wadpath)
                                .parent()
                                .map(|p| p.to_path_buf())
                                .unwrap_or_default();
                            match crate::vostream::VoStream::open(&data_dir) {
                                Ok(s) => vo_stream = Some(s),
                                Err(e) => vo_error = Some(e),
                            }
                        }
                        if vo_error.is_none() && vo_player.is_none() {
                            match crate::audioplay::Player::start() {
                                Some(p) => vo_player = Some(p),
                                None => vo_error = Some("no audio output device".into()),
                            }
                        }
                        match (&vo_player, &vo_error) {
                            (_, Some(e)) => status = format!("AUDIO: {e}"),
                            (Some(player), None) => match player.status() {
                                // The clip already playing pauses, and a paused one resumes.
                                Some(s) if s.clip == wave && !s.paused => player.pause(),
                                Some(s) if s.clip == wave => player.resume(),
                                _ => {
                                    let pcm = match (&level_audio, &vo_stream) {
                                        (Some(a), _) => a.clip_pcm(wave),
                                        (None, Some(vo)) => vo.clip_pcm(wave),
                                        (None, None) => Err("the voice-over stream is not open".to_string()),
                                    };
                                    match pcm {
                                        Ok(pcm) => {
                                            vo_from = level_audio.as_ref().map(|a| (wave, a.from_label(wave)));
                                            player.play(wave, pcm.samples, pcm.rate, pcm.channels);
                                        }
                                        Err(e) => status = format!("AUDIO: {e}"),
                                    }
                                }
                            },
                            _ => {}
                        }
                    }
                    // New Depot item from this: the line, cue or bank's contribution, through the
                    // Depot's New item dialog.
                    if let Some(c) = audio_page.shipment.take() {
                        depot_page.new_from(c.kind(), "", Some(c), Vec::new());
                        wb = Workbench::Depot;
                    }
                    if std::mem::take(&mut audio_page.pick_folder) {
                        if let Some(dir) = rfd::FileDialog::new()
                            .set_title("Export voice-over clips into…")
                            .set_directory(&audio_page.folder)
                            .pick_folder()
                        {
                            audio_page.folder = dir;
                        }
                    }
                    // Drain any outer intents the Missions panel asked the host to carry out.
                    // `pending_lua_open` is the Blueprint jump-to-source → luaview bridge.
                    if let Some((path, line)) = missions_panel.pending_lua_open.take() {
                        actions.push(Act::LuaOpenAt(path, line));
                    }
                    // New Depot item from this: the compiled script as a replace_lua item, its
                    // source written into the item's src/.
                    if let Some(req) = missions_panel.pending_shipment.take() {
                        let rel = std::path::Path::new("src").join(format!("{}.lua", req.target));
                        let c = mercs2_quartermaster::manifest::Contribution::ReplaceLua { target: req.target.clone(), source: rel.clone() };
                        depot_page.new_from("replace_lua", &req.target, Some(c), vec![(rel, req.source.into_bytes())]);
                        wb = Workbench::Depot;
                    }
                    // The Missions panel's "Load .profile…" verb asks the host for a native file
                    // picker. We do it inline here so the modal lives on the UI thread.
                    if std::mem::take(&mut missions_panel.pending_save_open) {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("profile", &["profile"])
                            .set_title("Load Mercenaries 2 save (.profile)")
                            .set_directory(
                                mercs2_formats::game_paths::saves_dir_from_env()
                                    .unwrap_or_else(|| std::path::PathBuf::from(".")),
                            )
                            .pick_file()
                        {
                            if let Err(e) = missions_panel.load_save(&path) {
                                status = format!("missions: {e}");
                            }
                        }
                    }
                    // A background build (Act::Build) reports back here. While it runs, the verb
                    // bar's spinner keeps egui repainting, so this polls every frame until it lands;
                    // the frame it completes, sync the app's status line to the panel's.
                    if qm.poll_build() {
                        status = qm.status().to_string();
                    }
                    // Saves follows the same drain-and-apply pattern: the panels emitted intents
                    // this frame, and the reducer lands them on the owned Panel so the next frame
                    // reads from the mutated state. Switching to another workbench never flushes
                    // `saves`; it is a long-lived piece of app state, not a per-frame scratchpad.
                    for act in std::mem::take(&mut saves_acts) {
                        crate::saves::apply(act, &mut saves);
                    }
                    for act in std::mem::take(&mut depot_acts) {
                        match depot_page.apply(act, cfg.depot_dir.as_deref(), qm_names.as_ref()) {
                            None => {}
                            Some(crate::depotpage::AppAct::OpenSettings) => {
                                wb = Workbench::Settings;
                                settings_section = SettingsSection::Depot;
                            }
                            Some(crate::depotpage::AppAct::ChooseWorkspace) => {
                                depot_page.status = choose_depot_dir(&mut cfg);
                                depot_page.refresh(cfg.depot_dir.as_deref(), qm_names.as_ref());
                            }
                            Some(crate::depotpage::AppAct::CopyToShipment(dir)) => {
                                depot_page.status = Some(copy_to_shipment(&mut qm, qm_names.as_ref(), cfg.depot_dir.as_deref(), &dir));
                                depot_page.refresh(cfg.depot_dir.as_deref(), qm_names.as_ref());
                            }
                            Some(crate::depotpage::AppAct::PickShipment) => {
                                if let Some(dir) = rfd::FileDialog::new()
                                    .set_title("Import a Shipment \u{2014} pick its folder")
                                    .pick_folder()
                                {
                                    depot_page.apply(
                                        crate::depotpage::Act::ImportOpen(dir),
                                        cfg.depot_dir.as_deref(),
                                        qm_names.as_ref(),
                                    );
                                }
                            }
                            Some(crate::depotpage::AppAct::LoadModel(hash, label)) => {
                                actions.push(Act::DepotLoadModel(hash, label));
                            }
                            Some(crate::depotpage::AppAct::FxPlay(a)) => depot_vfx_acts.push(a),
                            Some(crate::depotpage::AppAct::AnimPlay(a)) => depot_anim_acts.push(a),
                            // The wave playing pauses, a paused one resumes, any other plays.
                            Some(crate::depotpage::AppAct::PlaySound(wave)) => {
                                if depot_player.is_none() {
                                    depot_player = crate::audioplay::Player::start();
                                }
                                match &depot_player {
                                    None => depot_page.status = Some(Err("no audio output device".into())),
                                    Some(player) => match player.status() {
                                        Some(s) if s.clip == wave.id && !s.paused => player.pause(),
                                        Some(s) if s.clip == wave.id => player.resume(),
                                        _ => match wave.pcm() {
                                            Ok(pcm) => {
                                                depot_played_from = (depot_page.open.clone(), qm_stack.clone());
                                                player.play(wave.id, pcm.samples, pcm.rate, pcm.channels);
                                            }
                                            Err(e) => depot_page.status = Some(Err(e)),
                                        },
                                    },
                                }
                            }
                            // The model in the viewport run through the item's edited machine. Asked
                            // again on a later frame while the model is still loading; a machine the
                            // gate cannot run is reported, and the preview keeps what it showed.
                            Some(crate::depotpage::AppAct::PreviewMachine(hash, machine, node_state)) => {
                                match depot_preview.as_mut().filter(|p| p.hash == hash) {
                                    None => depot_page.states.reshow(),
                                    Some(p) => {
                                        let was = (p.machine.replace(*machine), std::mem::replace(&mut p.node_state, node_state));
                                        if let Err(e) = p.regate(&mut scene) {
                                            (p.machine, p.node_state) = was;
                                            depot_page.status = Some(Err(format!("the viewport cannot run the edited machine: {e}")));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    for act in live_acts.drain(..) {
                        match act {
                            crate::live::Act::OpenInShipment(label, subject) => actions.push(Act::StartShipment(label, subject)),
                        }
                    }
                    // ── Saves hero render: the Panel's own reducer only stamps a request slot;
                    // the real `load_model_data` + `shot::HeroRenderer::render_rgba` +
                    // `TextureHandle::set` runs via the egui-context stashed by `gui.run` on this
                    // frame. First render per hash pays the ~500 ms pipeline + mesh upload; every
                    // subsequent render (drag-orbit tick) is a camera-uniform write + draw +
                    // ~2.6 MB readback into a reused TextureHandle, usually under ~30 ms.
                    // English string table for display names (loadout tokens). Loaded once, the
                    // first frame the Saves page has a save list.
                    if saves.profiles.is_some() && saves.english.is_none() {
                        saves.english = Some(w.string_table("english"));
                    }
                    // Template names for the save's carried weapons (worldentity `Name` records).
                    if saves.profiles.is_some() && saves.templates.is_none() {
                        saves.templates = Some(w.template_names());
                    }
                    // The vz wardrobe and character map: what each save's costume byte restores as.
                    if saves.profiles.is_some() && saves.outfits.is_none() {
                        saves.outfits = Some(w.vz_outfits());
                    }
                    // The mission, reward and flow scripts the contract menu runs.
                    if saves.profiles.is_some() && saves.rules.is_none() {
                        saves.rules = Some(crate::game_rules::GameRules::load(&mut w));
                    }
                    if let (Some((hash, name)), Some(ctx)) =
                        (saves.pending_hero_render.take(), pending_ctx.as_ref())
                    {
                        // Camera read lazily: hero_cam gets populated by SetHeroCam on drag; a
                        // cold-start (no drag yet) falls through to OrbitCam::default().
                        let cam = saves
                            .hero_cam
                            .get(&hash)
                            .copied()
                            .unwrap_or_default();
                        let samplers = pixel_samplers
                            .as_ref()
                            .expect("the hero portrait renders only once the archive is open");
                        match ensure_hero_render(
                            &mut w,
                            samplers,
                            hash,
                            &name,
                            &cam,
                            saves.hero_view_px,
                            &mut hero_renderers,
                            saves.hero_textures.get(&hash).cloned(),
                            ctx,
                        ) {
                            Ok(tex) => {
                                saves.hero_textures.insert(hash, tex);
                            }
                            Err(e) => {
                                saves.hero_render_failed.insert(hash, e);
                            }
                        }
                    }
                    if lua_view.as_ref().is_some_and(|v| !v.open) {
                        lua_view = None;
                    }

                    // ── Execute the frame's queued actions (keyboard + GUI, one implementation). ──
                    for act in std::mem::take(&mut actions) {
                        match act {
                            Act::DepotLoadModel(hash, label) => match source_model_data(&mut w, &imported, hash) {
                                Ok(md) => {
                                    let p = build_preview(
                                        &mut w, &mut scene, (&mut depot_world, depot_scope), hash, label, md,
                                        &depot_preview, None, &index, &anim_sel, &lua_corpus,
                                    );
                                    // The Depot's orbit is the shown one while the Depot is open.
                                    let framing = (p.center, (p.radius * 2.4).clamp(1.5, 15000.0));
                                    if cam_is_depot {
                                        (cam_target, cam_dist) = framing;
                                    } else {
                                        (parked_cam.0, parked_cam.3) = framing;
                                    }
                                    depot_preview = Some(p);
                                }
                                Err(e) => depot_page.status = Some(Err(format!("{label}: {e}"))),
                            },
                            Act::LoadModelHash(hash, label) => {
                                let t0 = std::time::Instant::now();
                                match source_model_data(&mut w, &imported, hash) {
                                    Ok(md) => {
                                        let p = build_preview(
                                            &mut w, &mut scene, (&mut world, world_scope), hash, label.clone(), md,
                                            &preview, donor_ref.map(|(h, _)| h), &index, &anim_sel, &lua_corpus,
                                        );
                                        cam_target = p.center;
                                        cam_dist = (p.radius * 2.4).clamp(1.5, 15000.0);
                                        // Driving's bars and bench leave the model part of the window.
                                        if wb == Workbench::Domain(crate::domain::Domain::Driving) {
                                            cam_dist *= crate::drivingpage::framing(layer_screen.y);
                                        }
                                        sel_bone = None;
                                        preview = Some(p);
                                        // The loaded row is the cursor row, however it was loaded
                                        // (a click, the menu, Enter), when the list shows it.
                                        let rows = index.rows(kind);
                                        if let Some(vi) = filtered
                                            .iter()
                                            .position(|&ri| rows[ri].hash == hash && rows[ri].label() == label)
                                        {
                                            sel = vi;
                                        }
                                        // Loading a workbench template also sets it as the conform
                                        // donor (its container hosts the injected geometry).
                                        mod_donor = Some((hash, label.clone()));
                                        status = format!(
                                            "workbench template: {label} ({:.2}s)",
                                            t0.elapsed().as_secs_f32()
                                        );
                                    }
                                    Err(e) => status = format!("LOAD FAILED: {e}"),
                                }
                            }
                            Act::RetargetSetTarget(hash, label) => {
                                retarget_target = Some((hash, label.clone()));
                                if let Some(r) = &retarget {
                                    let (names, pos, parents) = target_bone_info(&mut w, hash, &index.names);
                                    let nr = crate::retarget::Retarget::build_full(
                                        r.source_bones.clone(), r.source_pos.clone(),
                                        r.source_ibm.clone(), r.source_parents.clone(), names, pos, parents,
                                    );
                                    status = format!(
                                        "target {label}: {}/{} source bones mapped",
                                        nr.mapped_count(),
                                        nr.source_bones.len()
                                    );
                                    retarget = Some(nr);
                                } else {
                                    status = "no rigged import — use Import rigged model… first".into();
                                }
                            }
                            Act::RetargetRemap => match (&retarget, &retarget_target) {
                                (Some(r), Some((hash, _))) => {
                                    let (names, pos, parents) = target_bone_info(&mut w, *hash, &index.names);
                                    let nr = crate::retarget::Retarget::build_full(
                                        r.source_bones.clone(), r.source_pos.clone(),
                                        r.source_ibm.clone(), r.source_parents.clone(), names, pos, parents,
                                    );
                                    status = format!(
                                        "remapped: {}/{} bones",
                                        nr.mapped_count(),
                                        nr.source_bones.len()
                                    );
                                    retarget = Some(nr);
                                }
                                _ => status = "need a rigged import AND a target skeleton".into(),
                            },
                            Act::RetargetApply => {
                                // RENDER-ACCURATE retarget: build the preview through the FAITHFUL
                                // char_skin path so the pedestal shows EXACTLY what the injected /
                                // shipped character looks like — re-posed onto the target skeleton
                                // with palette-relative skinning (expanded to global for the GPU).
                                // Preview == Export == in-game. The mesh is conformed into the target's
                                // bind space, so the target's own clips drive it directly (no cross
                                // retarget). The UI bone map is authoritative (fed to char_skin as
                                // overrides via `faithful_char_skin`).
                                let phash = preview.as_ref().map(|p| p.hash);
                                let ready = matches!(
                                    (&retarget, &retarget_target, &retarget_src_path),
                                    (Some(_), Some(_), Some(_))
                                );
                                let built = if let (true, Some(_)) = (ready, phash) {
                                    (|| -> Result<(mercs2_formats::char_skin::CharSkin, ModelData, String), String> {
                                        let src_path = retarget_src_path.clone().unwrap();
                                        let (thash, tl) = retarget_target.clone().unwrap();
                                        let rt = retarget.as_ref().unwrap();
                                        let mut paths = vec![wadpath.clone()];
                                        paths.extend(overlays.iter().cloned());
                                        let (cs, glb, _donor) =
                                            faithful_char_skin(&paths, thash, rt, &src_path)?;
                                        let target_rig = load_model_data(&mut w, thash)
                                            .map(|m| m.skin.rig)
                                            .unwrap_or_default();
                                        if target_rig.is_empty() {
                                            return Err(format!("target {tl} carries no skeleton"));
                                        }
                                        // Texture the conformed mesh from the SOURCE file's MATERIALS,
                                        // keyed by the material index each `CharGlbData` part already
                                        // carries. This used to re-import the file and copy its draws
                                        // across only if the two vertex streams matched byte for byte —
                                        // which a multi-mesh character never does (the two importers
                                        // merge in different orders), so every one of them previewed
                                        // bald. The part partition needs no such matching.
                                        let mats = match crate::import::load_material_textures(&src_path) {
                                            Ok(m) => m,
                                            Err(e) => {
                                                eprintln!(
                                                    "[skeleton] source materials unreadable ({e}); previewing untextured"
                                                );
                                                Default::default()
                                            }
                                        };
                                        let md: ModelData =
                                            crate::import::char_skin_to_imported(&cs, &glb, target_rig, Some(&mats))
                                                .into();
                                        Ok((cs, md, tl))
                                    })()
                                } else {
                                    Err("Apply needs a rigged import on the pedestal + a target skeleton".into())
                                };
                                match built {
                                    Ok((cs, md, tl)) => {
                                        let phash = phash.unwrap();
                                        let base = preview.as_ref().map(|p| p.label.clone()).unwrap_or_default();
                                        let base = base.split(" \u{25B8} ").next().unwrap_or(&base).to_string();
                                        let label = format!("{base} \u{25B8} {tl}");
                                        imported.insert(phash, md.clone());
                                        // Re-upload: the faithful mesh replaces the import's vertex buffer + bone count.
                                        scene.unload_model(world_scope, phash);
                                        let mut p = build_preview(
                                            &mut w, &mut scene, (&mut world, world_scope), phash, label, md, &preview,
                                            donor_ref.map(|(h, _)| h), &index, &anim_sel, &lua_corpus,
                                        );
                                        // The mesh is now in the TARGET skeleton's bind space, so the
                                        // target's clips drive it directly — clear any cross-retarget.
                                        p.retarget_source = None;
                                        cam_target = p.center;
                                        cam_dist = (p.radius * 2.4).clamp(0.5, 15000.0);
                                        // Prepend the validated full-body locomotion clips (idle/walk/run).
                                        const GOOD: [(u32, &str); 3] =
                                            [(0x24F8C8E6, "idle"), (0x53682784, "walk"), (0x867B166D, "run")];
                                        for (h, name) in GOOD.iter().rev() {
                                            if !p.clip_catalog.iter().any(|e| e.hash == *h) {
                                                p.clip_catalog.insert(
                                                    0,
                                                    ClipEntry {
                                                        hash: *h,
                                                        handles: Vec::new(),
                                                        label: (*name).into(),
                                                        name: Some((*name).into()),
                                                        values: Vec::new(),
                                                    },
                                                );
                                            }
                                        }
                                        // Auto-play ONLY the exact-transform path (container-dump proven).
                                        // The ESTIMATED transform nails the BIND pose (validated) but does
                                        // not capture the target bones' bind ROTATIONS, so LBS drifts under
                                        // animation — worst on complex rigs. Show the conformed BIND there;
                                        // the clip catalog stays so the user can still scrub if they want.
                                        let exact = cs.mode == mercs2_formats::char_skin::Mode::Exact;
                                        if exact {
                                            if let Some(ci) = p.clip_catalog.iter().position(|e| e.hash == 0x24F8C8E6) {
                                                p.cur_clip = Some(ci);
                                                p.anim_time = 0.0;
                                                p.playing = true;
                                                clip_loader.request(p.hash, &p.hier, p.clip_catalog[ci].hash);
                                                clip_seek = 0;
                                            }
                                        } else {
                                            p.playing = false;
                                            p.cur_clip = None;
                                        }
                                        preview = Some(p);
                                        status = format!(
                                            "retargeted onto {tl} (FAITHFUL): {} verts, palette {}/{} runs, {:?} transform — {}",
                                            cs.stats.verts,
                                            cs.palette_slots,
                                            cs.stats.range_count,
                                            cs.mode,
                                            if exact { "playing idle" } else { "showing BIND pose (estimated transform: animation needs a container dump; scrub a clip to preview it)" }
                                        );
                                    }
                                    Err(e) => status = format!("RETARGET FAILED: {e}"),
                                }
                            }
                            Act::ExportFaithfulCharacter => {
                                // FAITHFUL export: re-pose the imported rig onto the target skeleton
                                // with shipped-format skinning (palette-relative BLENDINDICES +
                                // INFO(56) range table, via mercs2_formats::char_skin — the inverse
                                // of the proven model_cubeize reader) and inject into the target donor.
                                let out = (|| -> Result<String, String> {
                                    let src_path = retarget_src_path
                                        .clone()
                                        .ok_or("import a rigged .glb first")?;
                                    let (thash, tlabel) = retarget_target
                                        .clone()
                                        .ok_or("pick a target skeleton first")?;
                                    let rt = retarget.as_ref().ok_or("pick a target skeleton first")?;
                                    // The SAME faithful path the preview renders — the UI bone map drives
                                    // it, so what you see on the pedestal is exactly what gets written.
                                    // The target container gives both the HIER skeleton and the injection
                                    // donor. Re-loads the source glb raw (exact f32 weights + node graph).
                                    let mut paths = vec![wadpath.clone()];
                                    paths.extend(overlays.iter().cloned());
                                    let (glb, donor, opts_lower) =
                                        faithful_lower_opts(&paths, thash, rt, &src_path)?;
                                    let Some(out_path) = rfd::FileDialog::new()
                                        .add_filter("model block", &["bin"])
                                        .set_title("Export faithful character block")
                                        .set_file_name(format!("{tlabel}_faithful.bin"))
                                        .save_file()
                                    else {
                                        return Ok("export cancelled".into());
                                    };
                                    let new_name = mercs2_formats::hash::pandemic_hash_m2(&format!(
                                        "{tlabel}_faithful"
                                    ));
                                    // ONE lowering, shared with the Quartermaster. This arm used to
                                    // hand-roll its own: single-host-or-error, `&[]` repoints, its
                                    // own ExternalMesh construction byte-for-byte identical to
                                    // char_lower's. It could not export what the Quartermaster
                                    // ships — this very fixture needs five host groups — so
                                    // "preview == shipped" was a claim with two code paths behind
                                    // it. Now there is one.
                                    let low = mercs2_formats::char_lower::character_into_donor(
                                        &donor, &glb, new_name, &opts_lower,
                                    )?;
                                    std::fs::write(&out_path, &low.block)
                                        .map_err(|e| format!("write {}: {e}", out_path.display()))?;
                                    for w in &low.warnings {
                                        eprintln!("faithful export: WARNING - {w}");
                                    }
                                    let checks = low
                                        .report
                                        .checks
                                        .iter()
                                        .map(|c| format!("{}={:?}", c.title, c.status))
                                        .collect::<Vec<_>>()
                                        .join(" ");
                                    Ok(format!(
                                        "EXPORTED {tlabel} - {} verts, palette {}/{} runs, hosts {:?}, {:?} [{checks}] -> {}",
                                        low.skin.stats.verts,
                                        low.skin.palette_slots,
                                        low.skin.stats.range_count,
                                        low.hosts,
                                        low.skin.mode,
                                        out_path.display()
                                    ))
                                })();
                                status = match out {
                                    Ok(s) => s,
                                    Err(e) => format!("EXPORT FAILED: {e}"),
                                };
                            }
                            Act::ExportShipment => {
                                // Driven by the LIVE retarget, which is the whole point: the
                                // convention table is derivable from the source file (the
                                // Quartermaster derives it itself when no map is supplied), so a
                                // map carrying only that adds nothing. What a rebuild cannot
                                // recover is the author moving a bone here — that decision exists
                                // nowhere but in this UI.
                                // Opened from the Library, the bench's work is a new thing: a Depot
                                // item, through the New item dialog, with the rig's .glb in its src/.
                                // Entered from a Shipment contribution, it updates that contribution.
                                if craft_subject.is_none() {
                                    let out = (|| -> Result<(), String> {
                                        let src_path = retarget_src_path.clone().ok_or("import a rigged .glb first")?;
                                        let (_thash, tlabel) = retarget_target.clone().ok_or("pick a target skeleton first")?;
                                        let rt = retarget.as_ref().ok_or("pick a target skeleton first")?;
                                        let file = src_path.file_name().ok_or_else(|| format!("{} has no file name", src_path.display()))?;
                                        let rel = std::path::Path::new("src").join(file);
                                        let bytes = std::fs::read(&src_path).map_err(|e| format!("{}: {e}", src_path.display()))?;
                                        let asset = src_path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "my_outfit".into());
                                        let (c, _st) = crate::shipment::outfit_contribution(&asset, "mattias", &tlabel, rel.clone(), rt)?;
                                        depot_page.new_from("add_outfit", &tlabel, Some(c), vec![(rel, bytes)]);
                                        Ok(())
                                    })();
                                    match out {
                                        Ok(()) => wb = Workbench::Depot,
                                        Err(e) => status = format!("NEW DEPOT ITEM FAILED: {e}"),
                                    }
                                    continue;
                                }
                                let out = (|| -> Result<String, String> {
                                    let src_path = retarget_src_path
                                        .clone()
                                        .ok_or("import a rigged .glb first")?;
                                    let (_thash, tlabel) = retarget_target
                                        .clone()
                                        .ok_or("pick a target skeleton first")?;
                                    let rt = retarget.as_ref().ok_or("pick a target skeleton first")?;
                                    // ADD to the open Shipment, scaffolding one only if there is
                                    // none. This used to unconditionally pick a folder and write a
                                    // whole new single-contribution manifest over it, which meant a
                                    // retarget could never join a Shipment already being assembled
                                    // — it replaced it, and re-pointed the dock at the replacement.
                                    let dir = qm.ensure_shipment(qm_names.as_ref())?;
                                    // Default the asset name off the Shipment folder, so the common
                                    // case needs no extra prompt; it is a plain YAML field the
                                    // contribution form can edit afterwards.
                                    let asset = dir
                                        .file_name()
                                        .map(|s| s.to_string_lossy().to_string())
                                        .unwrap_or_else(|| "my_outfit".into());
                                    // The bytes have to travel with the manifest or the Shipment
                                    // stops building the moment it changes machines.
                                    let model =
                                        crate::quartermaster::Panel::import_source(&dir, &src_path)?;
                                    let (c, st) = crate::shipment::outfit_contribution(
                                        &asset, "mattias", &tlabel, model, rt,
                                    )?;
                                    // Replace the contribution this bench was ENTERED from, if it
                                    // was entered from one; otherwise append. Always appending is
                                    // what made "edit the rig" produce a second copy of the outfit
                                    // rather than updating the one being worked on.
                                    let at =
                                        qm.upsert_contribution(qm_names.as_ref(), craft_subject, c)?;
                                    // Terse state, the way the status line reads elsewhere. The
                                    // hand-adjusted count leads because it is the reason the map
                                    // is worth writing: the convention table is derivable, that is
                                    // not.
                                    Ok(format!(
                                        "SHIPMENT contributions[{at}] {asset} · {} rows · {} hand-adjusted{} → {}",
                                        st.rows,
                                        st.manual,
                                        if st.unnamed > 0 {
                                            format!(" · {} unnamed → automap", st.unnamed)
                                        } else {
                                            String::new()
                                        },
                                        dir.display()
                                    ))
                                })();
                                status = match out {
                                    Ok(s) => s,
                                    Err(e) => format!("SHIPMENT EXPORT FAILED: {e}"),
                                };
                            }
                            Act::RetargetManual(src, tgt) => {
                                if let Some(r) = &mut retarget {
                                    r.set_manual(src, tgt);
                                    status = match tgt.and_then(|i| r.target_bones.get(i)) {
                                        Some(name) => format!("{} → {name} (manual)", r.source_bones.get(src).cloned().unwrap_or_default()),
                                        None => format!("{} → unmapped", r.source_bones.get(src).cloned().unwrap_or_default()),
                                    };
                                }
                            }
                            Act::RetargetAlignPos => {
                                if let Some(r) = &mut retarget {
                                    let filled = r.align_by_position();
                                    status = if filled > 0 {
                                        format!("aligned by 3D position: filled {filled} unmapped bones (shown as 'fuzzy' — review)")
                                    } else {
                                        "align by position: nothing to fill (need positions on both sides + name anchors, or already fully mapped)".into()
                                    };
                                }
                            }
                            Act::LoadRow(vi) => {
                                let Some(&ri) = filtered.get(vi) else { continue };
                                let row = &index.rows(kind)[ri];
                                match kind {
                                    Kind::Model => {
                                        let t0 = std::time::Instant::now();
                                        match source_model_data(&mut w, &imported, row.hash) {
                                            Ok(md) => {
                                                let p = build_preview(
                                                    &mut w, &mut scene, (&mut world, world_scope), row.hash,
                                                    row.label(), md, &preview, donor_ref.map(|(h, _)| h), &index,
                                                    &anim_sel, &lua_corpus,
                                                );
                                                cam_target = p.center;
                                                cam_dist = (p.radius * 2.4).clamp(1.5, 15000.0);
                                                status = format!(
                                                    "loaded {} [blk {}{}] in {:.2}s",
                                                    p.label,
                                                    row.block,
                                                    w.tag(row.src),
                                                    t0.elapsed().as_secs_f32()
                                                );
                                                sel_bone = None; // bone indices belong to the old rig
                                                preview = Some(p);
                                            }
                                            Err(e) => status = format!("LOAD FAILED: {e}"),
                                        }
                                    }
                                    Kind::Texture => {
                                        let copies = texture_copies(&mut w, row.hash, row.src, &row.others);
                                        let mut tv = TexView {
                                            copies,
                                            src: Some(row.src),
                                            ..TexView::of_list(vec![row.hash], vec![row.label()])
                                        };
                                        bind_tex_plate(&mut w, &mut scene, &mut tv);
                                        tex_view = Some(tv);
                                    }
                                    // A FaceFX actor (ASET type 34): the model of a template that wears
                                    // it loads with its face at the reference pose and its poses listed.
                                    // An anim set opens on its speaker, the entity the shipped scripts
                                    // bind it to (`facecast`).
                                    Kind::FaceFx => {
                                        use mercs2_formats::facefx::{parse_actor_container, parse_animset_container};
                                        use mercs2_formats::types::{TYPE_HASH_FACEFX_ACTOR, TYPE_HASH_FACEFX_ANIMSET};
                                        let (hash, label) = (row.hash, row.label());
                                        tex_view = None;
                                        if row.type_id != 34 && face_cast.is_none() {
                                            face_cast = Some(w.face_cast(&index.world_templates));
                                        }
                                        let opened = (|| -> Result<(String, FacePlay), String> {
                                            let (model, model_label, actor, set) = if row.type_id == 34 {
                                                let t = mercs2_engine::facecast::wearer(&index.world_templates, hash)
                                                    .ok_or_else(|| "no template wears this actor".to_string())?;
                                                (t.model, t.label(), hash, None)
                                            } else {
                                                let cast = match &face_cast {
                                                    Some(Ok(c)) => c,
                                                    Some(Err(e)) => return Err(format!("who speaks it could not be read: {e}")),
                                                    None => return Err("who speaks it was not read".into()),
                                                };
                                                let s = cast.sets.get(&hash).ok_or("no shipped script binds this set to anyone")?.as_ref().map_err(|e| e.clone())?;
                                                let set = parse_animset_container(&w.typed_container(TYPE_HASH_FACEFX_ANIMSET, hash)?)?.root;
                                                (s.model, s.template.clone(), s.actor, Some((label.clone(), set)))
                                            };
                                            let actor = parse_actor_container(&w.typed_container(TYPE_HASH_FACEFX_ACTOR, actor)?)?.root;
                                            let rig = mercs2_engine::anim::facefx::FaceRig::new(&actor)?;
                                            let anim = set.as_ref().and_then(|(_, s)| (!s.group.anims.is_empty()).then_some(0));
                                            // A take's name is the key of its line's text, as the
                                            // shipped subtitle tables write it.
                                            let texts = match &set {
                                                Some((_, s)) => w.string_table("english").map(|t| {
                                                    s.group
                                                        .anims
                                                        .iter()
                                                        .map(|a| t.get(&mercs2_formats::stringdb::key_hash(&a.name)).filter(|t| !t.trim().is_empty()).cloned())
                                                        .collect()
                                                }),
                                                None => Ok(Vec::new()),
                                            };
                                            Ok((model_label.clone(), FacePlay { model, actor: model_label, rig, set, anim, hold: None, time: 0.0, framed: false, play_on_open: true, voice_due: anim.is_some(), line: None, texts, card_shown: false, stopped: false }))
                                        })();
                                        match opened {
                                            Ok((model_label, f)) => {
                                                status = match &f.set {
                                                    Some((_, s)) => format!("{label}: {} anims on {model_label}'s face", s.group.anims.len()),
                                                    None => format!("{label}: {} face bones, {} poses", f.rig.bone_names().count(), f.rig.pose_names().count()),
                                                };
                                                if preview.as_ref().map(|p| p.hash) != Some(f.model) {
                                                    actions.push(Act::LoadModelHash(f.model, model_label));
                                                }
                                                face = Some(f);
                                            }
                                            Err(e) => status = format!("{label}: {e}"),
                                        }
                                    }
                                    // A clip: played on the hero, or the hero picker first when there is
                                    // none, ranked by the clip's bones.
                                    Kind::Animation => {
                                        let (clip, label) = (row.hash, row.label());
                                        let info = clip_infos.entry(clip).or_insert_with(|| clip_info(&mut w, clip)).clone();
                                        anim_clip = Some((clip, label.clone()));
                                        tex_view = None;
                                        manm_t = 0.0;
                                        match (&hero, info) {
                                            (_, Err(e)) => status = format!("{label}: {e}"),
                                            // A material animation drives no bone: its tracks show
                                            // in the inspector, nothing loads on the hero.
                                            (_, Ok(ClipInfo { material: Some(m), .. })) => {
                                                manm_t = m.time_span().0 as f32;
                                                status = format!(
                                                    "{label}: material animation \u{b7} {} groups \u{b7} {} tracks",
                                                    m.groups.len(),
                                                    m.track_count()
                                                );
                                            }
                                            (None, Ok(i)) => {
                                                if skeletons.is_none() && skel_rx.is_none() {
                                                    skel_error = None;
                                                    skel_rx = Some(crate::heroidx::spawn(w.labels.clone(), w.side_labels.clone()));
                                                }
                                                hero_picker = Some(HeroPicker {
                                                    what: format!("clip {label}"),
                                                    want: i.bones,
                                                    filter: String::new(),
                                                    then: Some((clip, label.clone())),
                                                });
                                                status = format!("{label}: pick the hero it plays on");
                                            }
                                            (Some(h), Ok(_)) => {
                                                if preview.as_ref().map(|p| (p.hash, p.label.as_str())) != Some((h.hash, h.label.as_str())) {
                                                    actions.push(Act::LoadModelHash(h.hash, h.label.clone()));
                                                }
                                                actions.push(Act::PlayClip(clip, label));
                                            }
                                        }
                                    }
                                    // A string table: every table's text side by side, this one first.
                                    Kind::Text if row.type_id == mercs2_formats::types::TYPE_ID_STRINGDB => {
                                        let mut sources = Vec::new();
                                        for r in index.rows(Kind::Text) {
                                            if r.type_id != mercs2_formats::types::TYPE_ID_STRINGDB {
                                                continue;
                                            }
                                            for src in std::iter::once(r.src).chain(r.others.iter().copied()) {
                                                sources.push(crate::textpage::Source {
                                                    hash: r.hash,
                                                    label: r.label(),
                                                    path: w.source_path(src).to_string(),
                                                });
                                            }
                                        }
                                        let lua: Vec<String> = lua_corpus.iter().map(|(_, c, _)| c.clone()).collect();
                                        text_page.ensure(sources, index.names.clone(), lua);
                                        text_page.open_table(row.hash);
                                        text_page.font = None;
                                        tex_view = None;
                                        status = format!("string table {}", row.label());
                                    }
                                    // A font: its pages with every glyph's box, read from the WAD
                                    // the row previews from; its pages resolve like any texture.
                                    Kind::Text if row.type_id == mercs2_formats::types::TYPE_ID_FONT => {
                                        let (hash, label, src) = (row.hash, row.label(), row.src);
                                        let opened = (|| -> Result<crate::textpage::FontView, String> {
                                            let file = std::path::Path::new(w.source_path(src))
                                                .file_name()
                                                .map_or_else(|| format!("source {src}"), |f| f.to_string_lossy().into_owned());
                                            let wad = w.source_mut(src).ok_or_else(|| format!("no source {src}"))?;
                                            let c = wad::extract_container_typed(wad, hash, mercs2_formats::types::TYPE_HASH_FONT)?;
                                            let font = mercs2_formats::font::parse_font(&c)?;
                                            let pages = font
                                                .pages
                                                .iter()
                                                .map(|&t| (name_or_hash(&index, t), w.texture_best(t).map(|td| crate::texpng::decode_bc(&td))))
                                                .collect();
                                            Ok(crate::textpage::FontView::new(hash, label.clone(), file, font, pages))
                                        })();
                                        match opened {
                                            Ok(f) => {
                                                status = format!("font {label}: {} glyphs on {} pages", f.font.glyphs.len(), f.pages.len());
                                                text_page.font = Some(f);
                                                text_page.table = None;
                                                tex_view = None;
                                            }
                                            Err(e) => status = format!("FONT FAILED: {label}: {e}"),
                                        }
                                    }
                                    // An effect: it plays on the pedestal, in the retail sim.
                                    Kind::Effect if row.type_id == mercs2_formats::types::TYPE_ID_EFFECT => {
                                        let (hash, label, src) = (row.hash, row.label(), row.src);
                                        let opened = (|| -> Result<crate::vfxview::VfxView, String> {
                                            ensure_fx_atlas(&mut scene, world_scope, &mut w, &mut vfx_rects, &mut vfx_atlas)?;
                                            let started_by = index.effect_starters.get(&hash).cloned().unwrap_or_default();
                                            let source = w.source_mut(src).ok_or("the row's archive is not open")?;
                                            let effect = mercs2_engine::game_world::load_effect(source, hash)?
                                                .ok_or_else(|| format!("0x{hash:08X} is no effect of its archive"))?;
                                            if let Some(old) = vfx_view.take() {
                                                old.close(&mut scene);
                                            }
                                            crate::vfxview::VfxView::open(world_scope, hash, label.clone(), effect, started_by, &vfx_rects, &mut scene)
                                        })();
                                        match opened {
                                            Ok(v) => {
                                                let open: Vec<_> = layer_view.take().into_iter().chain(layer_beside.drain(..)).collect();
                                                crate::layerview::close_all(open, &mut scene, (&mut world, world_scope), &[]);
                                                if let Some(p) = preview.take() {
                                                    world.despawn(p.entity).ok();
                                                    scene.forget_entity(p.scope, p.entity);
                                                    if donor_ref.map(|(h, _)| h) != Some(p.hash) {
                                                        scene.unload_model(p.scope, p.hash);
                                                    }
                                                }
                                                face = None;
                                                tex_view = None;
                                                (cam_target, cam_dist) = v.framing();
                                                status = format!("effect {label}: {} emitters, {} forces", v.effect.emitters.len(), v.effect.forces.len());
                                                vfx_view = Some(v);
                                            }
                                            Err(e) => status = format!("EFFECT FAILED: {label}: {e}"),
                                        }
                                    }
                                    // The other row of the tab: the `fxdict`, which nothing plays.
                                    Kind::Effect => status = format!("{}: the sprite rectangles of the vfx atlas", row.label()),
                                    // A movie: it plays in the viewport on the engine's player, read from
                                    // the WAD the row previews from.
                                    Kind::UiGfx => {
                                        let (hash, label, src) = (row.hash, row.label(), row.src);
                                        let opened = (|| -> Result<crate::movieview::MovieView, String> {
                                            if movie_shared.as_ref().is_none_or(|s| s.scripts != lua_corpus.len()) {
                                                let lua: Vec<String> = lua_corpus.iter().map(|(_, c, _)| c.clone()).collect();
                                                movie_shared = Some(crate::movieview::Shared::read(&mut w, &lua)?);
                                            }
                                            let shared = movie_shared.as_ref().expect("read above");
                                            crate::movieview::MovieView::open(&mut w, shared, hash, label.clone(), src)
                                        })();
                                        match opened {
                                            Ok(v) => {
                                                if let Some(old) = movie_view.replace(v) {
                                                    old.close(&mut gui);
                                                }
                                                tex_view = None;
                                                status = format!("movie {label}");
                                            }
                                            Err(e) => status = format!("MOVIE FAILED: {label}: {e}"),
                                        }
                                    }
                                    // A category with no faithful preview SAYS so rather than silently doing
                                    // nothing. It is browsable, and that is the honest state of it — the
                                    // standing rule against affordances that look like they work.
                                    other => {
                                        if let crate::index::Preview::None(why) = other.preview() {
                                            status = format!("{} — {why}", row.label());
                                        }
                                    }
                                }
                            }
                            a @ (Act::Tier(_) | Act::TierNext) => {
                                // The model is uploaded WHOLE, so switching LOD rung is free: it just
                                // changes `view_state` on this entity's render state. No rebuild, no
                                // re-upload, and no effect on other placed instances of the same hash
                                // (which the old per-hash `hidden_draws` path could not avoid).
                                let want = match a {
                                    Act::Tier(b) => preview.as_ref().map(|_| b),
                                    _ => preview.as_ref().and_then(|p| {
                                        (p.tiers.len() > 1).then(|| {
                                            let i =
                                                p.tiers.iter().position(|&b| b == p.tier).unwrap_or(0);
                                            p.tiers[(i + 1) % p.tiers.len()]
                                        })
                                    }),
                                };
                                let Some(bit) = want else {
                                    if preview.is_some() {
                                        status = "single-tier model (no other LOD rung)".into();
                                    }
                                    continue;
                                };
                                if let Some(p) = &mut preview {
                                    p.tier = bit;
                                    p.regate(&mut scene).unwrap_or_else(|e| panic!("{}: {e}", p.label));
                                    let ti = p.tiers.iter().position(|&b| b == bit).unwrap_or(0);
                                    status = format!(
                                        "LOD rung {} (0x{:02X}, {}/{}) — {} of {} groups drawn",
                                        bit.trailing_zeros(),
                                        bit,
                                        ti + 1,
                                        p.tiers.len().max(1),
                                        p.draws.len() - p.hidden.len(),
                                        p.draws.len()
                                    );
                                }
                            }
                            // On the Anims tab the clip keys step the tab's rows: each plays on the hero.
                            Act::ClipNav(d) if wb == Workbench::Inspect && kind == Kind::Animation => {
                                if !filtered.is_empty() {
                                    let n = filtered.len() as i32;
                                    sel = (sel as i32 + d).rem_euclid(n) as usize;
                                    actions.push(Act::LoadRow(sel));
                                }
                            }
                            Act::PlayClip(clip, label) => {
                                let Some(p) = &mut preview else {
                                    status = format!("{label}: no model is loaded to play it on");
                                    continue;
                                };
                                let ci = match p.clip_catalog.iter().position(|e| e.hash == clip) {
                                    Some(i) => i,
                                    None => {
                                        p.clip_catalog.push(ClipEntry {
                                            hash: clip,
                                            handles: Vec::new(),
                                            label: label.clone(),
                                            name: index.names.get(&clip).cloned(),
                                            values: Vec::new(),
                                        });
                                        p.clip_catalog.len() - 1
                                    }
                                };
                                actions.push(Act::ClipSel(ci));
                            }
                            Act::FaceAnim(i) => {
                                if let Some(f) = &mut face {
                                    f.anim = Some(i);
                                    f.hold = None;
                                    f.time = 0.0;
                                    f.voice_due = true;
                                    f.line = None;
                                    f.stopped = false;
                                    if let Some(p) = preview.as_mut().filter(|p| p.hash == f.model) {
                                        p.playing = true;
                                    }
                                }
                            }
                            Act::FaceStop => {
                                if let Some(f) = &mut face {
                                    f.time = 0.0;
                                    f.stopped = f.anim.is_some();
                                    f.voice_due = false;
                                    if let Some(p) = preview.as_mut().filter(|p| p.hash == f.model && p.cur_clip.is_none()) {
                                        p.playing = false;
                                    }
                                }
                            }
                            Act::LayerEntity(name) => {
                                let at = layer_view.as_ref().and_then(|v| v.entities.iter().position(|e| e.label() == name));
                                match at {
                                    Some(i) => layer_acts.push(crate::layerview::LayerAct::Select(i)),
                                    None => {
                                        eprintln!("--ui-state: no entity named {name:?} in the open layer");
                                        std::process::exit(2);
                                    }
                                }
                            }
                            Act::LayerFrame => {
                                if let Some(v) = &mut layer_view {
                                    v.selected = None;
                                    (cam_target, cam_dist) = v.framing();
                                }
                            }
                            // Run the open effect to a time and pause (the `fx_time` capture key).
                            Act::FxTime(t) => vfx_acts.push(crate::vfxview::VfxAct::Seek(t)),
                            // Pause at a time of the playing anim (the `face_time` capture key).
                            Act::FaceTime(t) => {
                                if let Some(f) = &mut face {
                                    f.time = t;
                                    f.stopped = false;
                                    f.play_on_open = false;
                                    f.voice_due = false;
                                    if let Some(p) = preview.as_mut().filter(|p| p.hash == f.model) {
                                        p.playing = false;
                                    }
                                }
                            }
                            Act::FaceHold(n) => {
                                if let Some(f) = &mut face {
                                    match n {
                                        Some(n) if !f.rig.pose_names().any(|p| p == n) => {
                                            let names: Vec<&str> = f.rig.pose_names().collect();
                                            status = format!("{}: no pose {n:?}; one of: {}", f.actor, names.join(", "));
                                        }
                                        n => {
                                            f.anim = None;
                                            f.hold = n;
                                            f.voice_due = false;
                                            f.line = None;
                                        }
                                    }
                                }
                            }
                            Act::HeroPick => {
                                let (what, want, then) = match &anim_clip {
                                    Some((clip, label)) => match clip_infos.get(clip) {
                                        Some(Ok(i)) if i.material.is_none() => {
                                            (format!("clip {label}"), i.bones.clone(), Some((*clip, label.clone())))
                                        }
                                        _ => (format!("clip {label}"), Vec::new(), None),
                                    },
                                    None => ("the Anims and FaceFX tabs".to_string(), Vec::new(), None),
                                };
                                if skeletons.is_none() && skel_rx.is_none() {
                                    skel_error = None;
                                    skel_rx = Some(crate::heroidx::spawn(w.labels.clone(), w.side_labels.clone()));
                                }
                                hero_picker = Some(HeroPicker { what, want, filter: String::new(), then });
                            }
                            Act::HeroClose => hero_picker = None,
                            Act::SetHero(hash, label) => {
                                let want = hero_picker.as_ref().map_or(Vec::new(), |hp| hp.want.clone());
                                // A model holding none of the bones it is chosen for is refused.
                                if !want.is_empty() {
                                    match skeletons.as_ref().and_then(|s| s.coverage(hash, &want)) {
                                        Some(0) => {
                                            status = format!("{label} holds none of the {} bones it would play — not made the hero", want.len());
                                            continue;
                                        }
                                        None => {
                                            status = format!("{label}: its skeleton is not read yet");
                                            continue;
                                        }
                                        Some(_) => {}
                                    }
                                }
                                let h = crate::settings::Hero { hash, label: label.clone() };
                                hero = Some(h.clone());
                                cfg.hero = Some(h);
                                status = match cfg.save() {
                                    Ok(p) => format!("hero {label} (saved in {})", p.display()),
                                    Err(e) => format!("hero {label} — SETTINGS NOT SAVED: {e}"),
                                };
                                actions.push(Act::LoadModelHash(hash, label));
                                if let Some(then) = hero_picker.take().and_then(|hp| hp.then) {
                                    actions.push(Act::PlayClip(then.0, then.1));
                                }
                            }
                            Act::NameValue(value, name) => {
                                let hashed = mercs2_formats::hash::pandemic_hash_m2_bytes(name.as_bytes());
                                status = match (&state_namer, hashed == value) {
                                    (Err(e), _) => format!("0x{value:08X} not named: {e}"),
                                    (Ok(_), false) => {
                                        format!("0x{value:08X} not named: {name:?} hashes to 0x{hashed:08X}")
                                    }
                                    (Ok(n), true) => match n.home.append(&name) {
                                        Err(e) => format!("0x{value:08X} not named: {e}"),
                                        Ok(_) => {
                                            let mut names = std::mem::take(&mut index.names);
                                            names.insert(value, name.clone());
                                            index.apply_names(names);
                                            filtered = refilter(&index, kind, &filter, lens);
                                            name_drafts.remove(&value);
                                            // Relabel every catalog clip the tables name.
                                            if let (Some(p), Some(sel)) = (&mut preview, anim_sel.as_ref()) {
                                                if let Some(cs) = p.character_set.clone() {
                                                    let fresh: HashMap<u32, ClipEntry> =
                                                        character_catalog(&index, sel, AnimSelector::character_name(&cs))
                                                            .into_iter()
                                                            .map(|e| (e.hash, e))
                                                            .collect();
                                                    for e in p.clip_catalog.iter_mut() {
                                                        if let Some(f) = fresh.get(&e.hash) {
                                                            e.name = f.name.clone();
                                                            e.label = f.label.clone();
                                                        }
                                                    }
                                                }
                                            }
                                            format!(
                                                "0x{value:08X} = {name} — written to {}",
                                                n.home.path.display()
                                            )
                                        }
                                    },
                                };
                            }
                            a @ (Act::ClipSel(_) | Act::ClipNav(_)) => {
                                clip_seek = 0; // user chose a clip — stop auto-seeking
                                if let Some(p) = &mut preview {
                                    if !p.clip_catalog.is_empty() {
                                        let n = p.clip_catalog.len();
                                        let ci = match (a, p.cur_clip) {
                                            (Act::ClipSel(i), _) => i.min(n - 1),
                                            (Act::ClipNav(d), Some(i)) => {
                                                (i as i32 + d).rem_euclid(n as i32) as usize
                                            }
                                            (Act::ClipNav(d), None) => {
                                                if d > 0 { 0 } else { n - 1 }
                                            }
                                            _ => unreachable!(),
                                        };
                                        p.cur_clip = Some(ci);
                                        p.anim_time = 0.0;
                                        p.playing = true;
                                        let hash = p.clip_catalog[ci].hash;
                                        match p.clip_cache.get(&hash) {
                                            // Cold clip: decode on the loader thread; the anim
                                            // update plays it as soon as the cache fills.
                                            None => {
                                                clip_loader.request(p.hash, &p.hier, hash);
                                                status = format!(
                                                    "loading clip {}…",
                                                    p.clip_catalog[ci].label
                                                );
                                            }
                                            Some(None) => {
                                                status = unplayable(&clip_infos, hash, &p.clip_catalog[ci].label, &p.hier);
                                            }
                                            Some(Some(_)) => {}
                                        }
                                    }
                                }
                            }
                            Act::ClipStop => {
                                if preview.as_ref().is_some_and(|p| p.cur_clip.is_none()) {
                                    actions.push(Act::FaceStop);
                                }
                                if let Some(p) = &mut preview {
                                    p.cur_clip = None;
                                    p.playing = false;
                                    let _ = world
                                        .insert_one(p.entity, SkinPalette { mats: p.bind.clone() });
                                }
                            }
                            Act::PlayPause => {
                                if vfx_view.is_some() {
                                    vfx_acts.push(crate::vfxview::VfxAct::Pause);
                                }
                                if let Some(p) = &mut preview {
                                    let on_face = face.as_mut().filter(|f| f.model == p.hash);
                                    match on_face {
                                        // A stopped take plays from the top.
                                        Some(f) if f.stopped => {
                                            f.stopped = false;
                                            f.time = 0.0;
                                            p.playing = true;
                                        }
                                        Some(_) => p.playing = !p.playing,
                                        None if p.cur_clip.is_some() => p.playing = !p.playing,
                                        None => {}
                                    }
                                }
                            }
                            Act::GroupToggle(gi) => {
                                if let Some(p) = &mut preview {
                                    if gi < p.draws.len() {
                                        let hide = !p.hidden.contains(&gi);
                                        if hide {
                                            p.hidden.insert(gi);
                                        } else {
                                            p.hidden.remove(&gi);
                                        }
                                        scene.set_draw_hidden(p.scope, p.hash, gi, hide);
                                    }
                                }
                            }
                            Act::StartShipment(label, subject) => {
                                // The menu offers this only for a subject some kind takes.
                                let Some(kind) = crate::quartermaster::first_route(subject) else {
                                    status = format!("START A SHIPMENT FAILED: no kind takes {label}");
                                    continue;
                                };
                                let Some(dir) = rfd::FileDialog::new()
                                    .set_title("New Shipment — pick an empty folder")
                                    .pick_folder()
                                else {
                                    continue;
                                };
                                match qm.start_from(&dir, qm_names.as_ref(), kind, &label) {
                                    Ok(at) => {
                                        wb = Workbench::Quartermaster;
                                        status = format!(
                                            "new Shipment {} — contributions[{at}] {kind} from {label}",
                                            dir.display()
                                        );
                                    }
                                    Err(e) => status = format!("START A SHIPMENT FAILED: {e}"),
                                }
                            }
                            Act::OpenExport(hash, label) => {
                                // The outfit on show, when this is the loaded kit-template row.
                                let outfit = preview
                                    .as_ref()
                                    .filter(|p| p.hash == hash && p.label == label)
                                    .and_then(|p| p.kit.as_ref())
                                    .and_then(|(_, shown)| shown.as_ref())
                                    .map(|(_, n)| *n);
                                export_dialog =
                                    Some(ExportDialog::new(hash, &label, outfit, imported.contains_key(&hash)));
                            }
                            Act::ExportFolder => {
                                if let Some(d) = export_dialog.as_mut() {
                                    if let Some(f) = rfd::FileDialog::new()
                                        .set_title("Export into…")
                                        .set_directory(&d.folder)
                                        .pick_folder()
                                    {
                                        d.folder = f;
                                    }
                                }
                            }
                            Act::RunExport => {
                                let Some(d) = export_dialog.take() else { continue };
                                if let Some(why) = d.refusal(d.format) {
                                    status = format!("EXPORT FAILED: {why}");
                                    export_dialog = Some(d);
                                    continue;
                                }
                                match d.format {
                                    // The OBJ writer decodes nothing heavy; safe inline.
                                    ExportFormat::Obj => {
                                        status = match source_model_data(&mut w, &imported, d.hash)
                                            .and_then(|md| export_model_data(&md, &d.folder, &d.name))
                                        {
                                            Ok(dir) => format!("exported {} -> {dir}", d.label),
                                            Err(e) => format!("EXPORT FAILED: {e}"),
                                        };
                                    }
                                    // The rigged bundle decodes every clip, so it runs on a worker
                                    // and the progress window reports until it lands.
                                    ExportFormat::Bundle => {
                                        if exporter.is_some() {
                                            status = "EXPORT FAILED: another export is still running".into();
                                            export_dialog = Some(d);
                                            continue;
                                        }
                                        status = format!("exporting {}…", d.label);
                                        exporter = Some(export_bundle_in_background(
                                            wadpath.clone(),
                                            overlays.clone(),
                                            d.hash,
                                            d.label.clone(),
                                            d.name.clone(),
                                            index.clone(),
                                            d.folder.clone(),
                                            d.outfit,
                                        ));
                                    }
                                }
                            }
                            // ── Library routing: an asset becomes a contribution.
                            //
                            // Plan 02 line 88 specified this and it had no implementation — there
                            // was no code path from an Inspect selection into `qm` whatsoever, so
                            // the only verb the Library offered for an asset was OBJ export.
                            // The Depot's New item dialog on this kind, seeded with the asset; Create
                            // makes the item and opens it, where the stub is finished. With no
                            // workspace set the Depot asks for one first, and the dialog waits.
                            Act::NewDepotItem(kind, _hash, label) => {
                                depot_page.new_from(kind, &label, None, Vec::new());
                                wb = Workbench::Depot;
                            }
                            Act::Bench(bench, hash, label) => {
                                // The work happens in the bench and nothing is written until it
                                // saves: opened from the Library it has no contribution yet, and its
                                // save appends the new one.
                                craft_subject = None;
                                wb = bench_page(bench);
                                match bench {
                                    // The rig bench needs a TARGET skeleton; the asset is it.
                                    crate::quartermaster::Craft::Rig => {
                                        actions.push(Act::RetargetSetTarget(hash, label.clone()));
                                    }
                                    crate::quartermaster::Craft::Conform => {
                                        actions.push(Act::ModDonor(hash, label.clone()));
                                    }
                                }
                                status = format!("{} — donor {label}", wb.verb());
                            }
                            Act::LoadTexture(hash, label) => {
                                // The plate is bound here: an unbound view showed the previous
                                // plate (or the shell art) under this texture's caption.
                                let row = index.textures().iter().find(|r| r.hash == hash).cloned();
                                let mut tv = TexView::of_list(vec![hash], vec![label.clone()]);
                                if let Some(r) = row {
                                    tv.copies = texture_copies(&mut w, hash, r.src, &r.others);
                                    tv.src = Some(r.src);
                                }
                                bind_tex_plate(&mut w, &mut scene, &mut tv);
                                tex_view = Some(tv);
                                status = format!("texture {label}");
                            }
                            Act::IsolateGroup(gi) => {
                                if let Some(p) = &mut preview {
                                    for g in 0..p.draws.len() {
                                        let hide = g != gi;
                                        if hide {
                                            p.hidden.insert(g);
                                        } else {
                                            p.hidden.remove(&g);
                                        }
                                        scene.set_draw_hidden(p.scope, p.hash, g, hide);
                                    }
                                    status = format!("isolated draw group {gi}");
                                }
                            }
                            Act::ShowAllGroups => {
                                if let Some(p) = &mut preview {
                                    for g in 0..p.draws.len() {
                                        scene.set_draw_hidden(p.scope, p.hash, g, false);
                                    }
                                    p.hidden.clear();
                                }
                            }
                            Act::RotorInput(v) => {
                                if let Some(p) = &mut preview {
                                    p.rotor_input = v;
                                }
                            }
                            Act::SetHealth(h) => {
                                if let Some(p) = &mut preview {
                                    p.health = h.clamp(0.0, 1.0);
                                    if let Some(sm) = &p.machine {
                                        // Run the machine from health: pick each node's state, then
                                        // node-enable → render state. This IS the object's damage axis.
                                        p.node_state = mercs2_formats::orchestrator::node_states_for_health(
                                            sm, p.health, 0.99,
                                        );
                                        p.regate(&mut scene).unwrap_or_else(|e| panic!("{}: {e}", p.label));
                                        let drawn = p.draws.len() - p.hidden.len();
                                        status = format!(
                                            "health {:.0}% — {drawn}/{} groups drawn",
                                            p.health * 100.0,
                                            p.draws.len()
                                        );
                                    }
                                }
                            }
                            Act::ToggleRuin => {
                                if let Some(p) = &mut preview {
                                    p.hide_ruin = !p.hide_ruin;
                                    let mut n = 0usize;
                                    for (gi, d) in p.draws.iter().enumerate() {
                                        let ruin = d
                                            .diffuse
                                            .map(|h| name_or_hash(&index, h).to_lowercase().contains("ruin"))
                                            .unwrap_or(false);
                                        if ruin {
                                            n += 1;
                                            if p.hide_ruin {
                                                p.hidden.insert(gi);
                                                scene.set_draw_hidden(p.scope, p.hash, gi, true);
                                            } else {
                                                p.hidden.remove(&gi);
                                                scene.set_draw_hidden(p.scope, p.hash, gi, false);
                                            }
                                        }
                                    }
                                    status = format!(
                                        "{} {n} *_ruin* sub-strip(s)",
                                        if p.hide_ruin { "hid" } else { "restored" }
                                    );
                                }
                            }
                            Act::NodeState(ni, si) => {
                                if let Some(p) = &mut preview {
                                    if let Some(sm) = &p.machine {
                                        if let Some(slot) = p.node_state.get_mut(ni) {
                                            *slot = si;
                                        }
                                        let sname = sm
                                            .nodes
                                            .get(ni)
                                            .and_then(|n| n.states.get(si))
                                            .map(|s| name_or_hash(&index, s.name_hash))
                                            .unwrap_or_default();
                                        // Re-execute the machine into a node-enable table and hand it
                                        // to the entity's render state. Node-keyed, like the engine.
                                        p.regate(&mut scene).unwrap_or_else(|e| panic!("{}: {e}", p.label));
                                        status = format!("node {ni} -> state {sname}");
                                    }
                                }
                            }
                            Act::Outfit(template, n) => {
                                if let Some(p) = &mut preview {
                                    status = match show_outfit(p, &mut scene, &template, n) {
                                        Ok(s) => s,
                                        Err(e) => format!("OUTFIT FAILED: {e}"),
                                    };
                                }
                            }
                            Act::ImportModel => {
                                if phase == Phase::Ready {
                                    if let Some(path) = rfd::FileDialog::new()
                                        .add_filter("model", &["glb", "gltf", "obj"])
                                        .set_title("Import model — .glb / .gltf / .obj")
                                        .pick_file()
                                    {
                                        status = import_file(
                                            &path, &mut w, &mut scene, (&mut world, world_scope), &mut imported,
                                            &mut preview, &mut cam_target, &mut cam_dist,
                                            &mut retarget, &retarget_target, &mut retarget_src_path,
                                            &mut wb, &mut sel_bone,
                                            donor_ref.map(|(h, _)| h), &index, &anim_sel, &lua_corpus,
                                        );
                                    }
                                }
                            }
                            Act::ClearImport => {
                                // Unload the current import from the GPU + the in-app store and reset
                                // every retarget field, so the next import starts from a clean slate.
                                if let Some(p) = preview.take() {
                                    scene.unload_model(p.scope, p.hash);
                                    imported.remove(&p.hash);
                                }
                                retarget = None;
                                retarget_target = None;
                                retarget_src_path = None;
                                sel_bone = None;
                                show_target_picker = false;
                                status = "cleared import — drop a .glb or use Import to start over".into();
                            }
                            Act::TexOfPreview => {
                                if let Some(p) = &preview {
                                    if !p.tex_hashes.is_empty() {
                                        let mut tv = TexView::of_list(
                                            p.tex_hashes.clone(),
                                            p.tex_hashes.iter().map(|h| name_or_hash(&index, *h)).collect(),
                                        );
                                        bind_tex_plate(&mut w, &mut scene, &mut tv);
                                        tex_view = Some(tv);
                                    }
                                }
                            }
                            Act::TexNav(d) => {
                                if let Some(tv) = &mut tex_view {
                                    let n = tv.hashes.len() as i32;
                                    tv.idx = (tv.idx as i32 + d).rem_euclid(n) as usize;
                                    bind_tex_plate(&mut w, &mut scene, tv);
                                }
                            }
                            Act::TexSource(s) => {
                                if let Some(tv) = &mut tex_view {
                                    tv.src = Some(s);
                                    bind_tex_plate(&mut w, &mut scene, tv);
                                }
                            }
                            Act::LuaOpen(path) => {
                                match lua_corpus.iter().find(|(p, _, _)| *p == path) {
                                    Some((_, content, _)) => {
                                        let needle = preview
                                            .as_ref()
                                            .map(|p| p.lua_needle.clone())
                                            .unwrap_or_default();
                                        lua_view = Some(crate::luaview::LuaView::new(
                                            &path, content, &needle,
                                        ));
                                    }
                                    None => status = format!("script not in corpus: {path}"),
                                }
                            }
                            Act::LuaOpenAt(path, line) => {
                                match lua_corpus.iter().find(|(p, _, _)| *p == path) {
                                    Some((_, content, _)) => {
                                        let mut v = crate::luaview::LuaView::new(&path, content, "");
                                        v.scroll_to_line(line);
                                        lua_view = Some(v);
                                    }
                                    None => status = format!("script not in corpus: {path}"),
                                }
                            }
                            Act::ModDonor(h, l) => {
                                status = format!("mod donor set: {l} (0x{h:08X})");
                                mod_donor = Some((h, l));
                            }
                            Act::ModAdd(name) => {
                                let Some(p) = &preview else { continue };
                                let Some(md) = imported.get(&p.hash) else {
                                    status = "the preview is not an imported model".into();
                                    continue;
                                };
                                let Some((donor, donor_label)) = mod_donor.clone() else {
                                    continue;
                                };
                                let hash = mercs2_formats::hash::pandemic_hash_m2(&name);
                                if mod_items.iter().any(|it| it.hash == hash) {
                                    status = format!("mod project already has 0x{hash:08X}");
                                    continue;
                                }
                                let mesh =
                                    external_mesh_transformed(md, conform_scale, conform_t, conform_r);
                                let (nv, nt) = (mesh.positions.len(), mesh.tris.len());
                                mod_items.push(crate::publish::NewModelItem {
                                    name: name.clone(),
                                    hash,
                                    donor,
                                    donor_label,
                                    target_group: mod_group,
                                    flip: conform_flip,
                                    mesh,
                                    diffuse: None,
                                    specular: None,
                                    normal: None,
                                });
                                status = format!(
                                    "queued new asset {name} (0x{hash:08X}) — {nv} verts, {nt} tris"
                                );
                            }
                            Act::ModRemove(i) => {
                                if i < mod_items.len() {
                                    mod_items.remove(i);
                                }
                            }
                            Act::Publish => {
                                if mod_items.is_empty() || publisher.is_some() {
                                    continue;
                                }
                                // If a prior publish of the same path is loaded as an overlay,
                                // drop it first — its open file handle would block the write.
                                let out_l = mod_out.to_lowercase();
                                if let Some(i) =
                                    w.labels.iter().position(|l| l.to_lowercase() == out_l)
                                {
                                    if i == 0 {
                                        status = "output path equals the BASE wad — refusing".into();
                                        continue;
                                    }
                                    w.wads.remove(i);
                                    w.labels.remove(i);
                                    let names = std::mem::take(&mut index.names);
                                    index = AssetIndex::build(&w.wads, &w.side, names);
                                    index.level_src = level_source(&w, &level);
                                    // The dropped overlay may have carried the worldentity in use.
                                    let kit_templates = match load_kit_templates(&mut w) {
                                        Ok(t) => t,
                                        Err(e) => {
                                            status = format!("kit templates unreadable, no template rows: {e}");
                                            KitTemplates::default()
                                        }
                                    };
                                    index.add_kit_templates(&kit_templates);
                                    filtered = refilter(&index, kind, &filter, lens);
                                    inventory_dirty = true;
                                    sel = sel.min(filtered.len().saturating_sub(1));
                                }
                                status = format!(
                                    "publishing {} asset(s) to {mod_out}…",
                                    mod_items.len()
                                );
                                publisher = Some(crate::publish::publish_in_background(
                                    w.labels.clone(),
                                    mod_items.clone(),
                                    std::path::PathBuf::from(mod_out.clone()),
                                ));
                            }
                            Act::ConformAutofit => {
                                let Some((dh, _)) = mod_donor.as_ref().map(|(h, l)| (*h, l.clone()))
                                else {
                                    status = "auto-fit: set a donor first".into();
                                    continue;
                                };
                                let Some(imp) = preview.as_ref().and_then(|p| imported.get(&p.hash))
                                else {
                                    status = "auto-fit: the pedestal is not an imported model".into();
                                    continue;
                                };
                                match load_model_data(&mut w, dh) {
                                    Ok(donor_md) => {
                                        let (s, t) = conform_autofit(&donor_md, imp);
                                        conform_scale = s;
                                        conform_t = t;
                                        conform_r = [0.0; 3];
                                        status = format!(
                                            "auto-fit: scale {:.3}, pos [{:.2}, {:.2}, {:.2}]",
                                            s, t[0], t[1], t[2]
                                        );
                                    }
                                    Err(e) => status = format!("auto-fit: donor load failed: {e}"),
                                }
                            }
                            Act::LoadDonorRef => {
                                let Some((dh, dl)) = mod_donor.clone() else {
                                    status = "donor ref: set a donor first".into();
                                    continue;
                                };
                                if !scene.has_model(world_scope, dh) {
                                    if let Err(e) = load_gpu_only(&mut w, (&mut scene, world_scope), dh) {
                                        status = format!("donor ref: {e}");
                                        continue;
                                    }
                                }
                                let rest = scene.model_rest_palette(world_scope, dh);
                                let e = world.spawn((
                                    Transform {
                                        translation: Vec3::ZERO,
                                        rotation: Quat::IDENTITY,
                                        scale: Vec3::ONE,
                                    },
                                    ModelRef { model: dh },
                                    AnimState::default(),
                                    SkinPalette { mats: rest },
                                ));
                                let rs = default_render_state(&mut w, dh);
                                scene.set_entity_render_state(world_scope, e, rs);
                                // One reference at a time: the new donor replaces the last.
                                if let Some((old, oe)) = donor_ref.replace((dh, e)) {
                                    world.despawn(oe).ok();
                                    scene.forget_entity(world_scope, oe);
                                    if old != dh && preview.as_ref().map(|p| p.hash) != Some(old) {
                                        scene.unload_model(world_scope, old);
                                    }
                                }
                                status = format!("donor reference at origin: {dl}");
                            }
                            Act::TexClose => {
                                tex_view = None;
                                // Restore the shell-plate backdrop the plate view overwrote.
                                if let Some(td) = &shell_plate {
                                    scene.set_loading_art(td);
                                }
                            }
                        }
                    }

                    // ── Bone highlight: glow cards at the hovered/pinned bone's POSED position
                    // (WorldBind · Skin, so it tracks the playing animation). Cleared when
                    // nothing is hovered/pinned. ──
                    {
                        let mut cards: Vec<mercs2_engine::particles::GlowCard> = Vec::new();
                        if let Some(p) = &preview {
                            let pal = world.get::<&SkinPalette>(p.entity).ok();
                            let mut push = |i: usize, color: [f32; 4]| {
                                let Some(b) = p.rig.get(i) else { return };
                                let m = match pal.as_ref().and_then(|pl| pl.mats.get(i)) {
                                    Some(sm) => {
                                        mercs2_formats::skeleton::mat4_mul(&b.world_bind, sm)
                                    }
                                    None => b.world_bind,
                                };
                                cards.push(mercs2_engine::particles::GlowCard {
                                    pos: [m[3][0], m[3][1], m[3][2]],
                                    size: (p.radius * 0.08).clamp(0.03, 0.8),
                                    color,
                                });
                            };
                            if let Some(i) = hovered_bone {
                                push(i, [1.0, 0.82, 0.30, 0.9]); // gold: transient hover
                            }
                            if let Some(i) = sel_bone {
                                if hovered_bone != Some(i) {
                                    push(i, [0.35, 0.9, 1.0, 0.9]); // cyan: pinned
                                }
                            }
                            // Skeleton workbench: also MARK the mesh the hovered bone drives — a scatter of
                            // amber dots on a sample of the vertices weighted to it (posed, so they track the
                            // clip). Shows exactly what geometry a bone controls, for confident manual mapping.
                            if let (Workbench::Skeleton, Some((bone, is_source)), Some(r)) =
                                (wb, hover_skel, retarget.as_ref())
                            {
                                // Resolve the hovered bone into the PREVIEW's current space: before Apply the
                                // preview is the raw import (SOURCE joints/positions); after Apply it's the
                                // retargeted mesh (TARGET joints, posed by the grafted rig). `scatter_bone` is
                                // the joint index the preview verts actually use.
                                let retargeted = !p.rig.is_empty();
                                let (scatter_bone, glow_pos): (Option<usize>, Option<[f32; 3]>) = if retargeted {
                                    let t = if is_source {
                                        r.map.get(bone).and_then(|m| m.target_index)
                                    } else {
                                        Some(bone)
                                    };
                                    let gp = t.and_then(|ti| {
                                        p.rig.get(ti).map(|b| {
                                            let m = match pal.as_ref().and_then(|pl| pl.mats.get(ti)) {
                                                Some(sm) => mercs2_formats::skeleton::mat4_mul(&b.world_bind, sm),
                                                None => b.world_bind,
                                            };
                                            [m[3][0], m[3][1], m[3][2]]
                                        })
                                    });
                                    (t, gp)
                                } else if is_source {
                                    (Some(bone), r.source_pos.get(bone).copied())
                                } else {
                                    (None, None) // donor bone but no retargeted mesh yet — nothing to show
                                };
                                if let Some(gp) = glow_pos {
                                    // Layered marker: a big soft halo + a hot core so the joint
                                    // reads at a glance even through the ghosted mesh.
                                    cards.push(mercs2_engine::particles::GlowCard {
                                        pos: gp,
                                        size: (p.radius * 0.24).clamp(0.08, 1.2),
                                        color: [1.0, 0.85, 0.35, 0.35], // gold halo
                                    });
                                    cards.push(mercs2_engine::particles::GlowCard {
                                        pos: gp,
                                        size: (p.radius * 0.11).clamp(0.04, 0.5),
                                        color: [1.0, 0.95, 0.75, 1.0], // hot white-gold core
                                    });
                                }
                                if let Some(sb) = scatter_bone {
                                    if let Some(md) = imported.get(&p.hash) {
                                        let step = (md.verts.len() / 700).max(1);
                                        for v in md.verts.iter().step_by(step) {
                                            let drive: f32 = (0..4)
                                                .filter(|&k| v.joints[k] as usize == sb)
                                                .map(|k| v.weights[k] as f32 / 255.0)
                                                .sum();
                                            if drive < 0.12 {
                                                continue;
                                            }
                                            let (mut wp, mut wsum) = (glam::Vec3::ZERO, 0.0f32);
                                            for k in 0..4 {
                                                let w = v.weights[k] as f32 / 255.0;
                                                if w <= 0.0 {
                                                    continue;
                                                }
                                                let m = pal
                                                    .as_ref()
                                                    .and_then(|pl| pl.mats.get(v.joints[k] as usize))
                                                    .map(|m| glam::Mat4::from_cols_array_2d(m))
                                                    .unwrap_or(glam::Mat4::IDENTITY);
                                                wp += w * m.transform_point3(glam::Vec3::from(v.pos));
                                                wsum += w;
                                            }
                                            if wsum > 1e-6 {
                                                wp /= wsum;
                                            }
                                            // Brighter where the bone drives the vert harder.
                                            let a = 0.45 + 0.45 * drive.min(1.0);
                                            cards.push(mercs2_engine::particles::GlowCard {
                                                pos: wp.to_array(),
                                                size: (p.radius * 0.035).clamp(0.012, 0.2),
                                                color: [1.0, 0.5, 0.12, a], // amber mesh scatter
                                            });
                                        }
                                    }
                                }
                            }
                            // Workbench: every node as a spatial anchor (after the hover/pin closure
                            // releases its &mut cards). Colour by role heuristic — translated-away
                            // nodes = functional attach points (rotor/skid/seat/tail/hardpoint);
                            // nodes at the origin = structural/break-piece parents — so the user can
                            // map imported geometry onto them by sight.
                            if show_nodes && eff == Workbench::Mods {
                                // Posed world position of every node.
                                let node_pos: Vec<[f32; 3]> = p
                                    .rig
                                    .iter()
                                    .enumerate()
                                    .map(|(i, b)| {
                                        let m = match pal.as_ref().and_then(|pl| pl.mats.get(i)) {
                                            Some(sm) => mercs2_formats::skeleton::mat4_mul(&b.world_bind, sm),
                                            None => b.world_bind,
                                        };
                                        [m[3][0], m[3][1], m[3][2]]
                                    })
                                    .collect();
                                // INTERLINK: dotted segments from each node to its parent so the
                                // HIER hierarchy is legible (which nodes hang off which).
                                for (i, b) in p.rig.iter().enumerate() {
                                    if b.parent < 0 {
                                        continue;
                                    }
                                    let Some(a) = node_pos.get(b.parent as usize).copied() else {
                                        continue;
                                    };
                                    let c = node_pos[i];
                                    let d = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
                                    if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < 0.01 {
                                        continue; // coincident with parent — no visible link
                                    }
                                    for s in 1..5 {
                                        let f = s as f32 / 5.0;
                                        cards.push(mercs2_engine::particles::GlowCard {
                                            pos: [a[0] + d[0] * f, a[1] + d[1] * f, a[2] + d[2] * f],
                                            size: (p.radius * 0.012).clamp(0.008, 0.12),
                                            color: [0.25, 0.75, 0.85, 0.55], // teal link
                                        });
                                    }
                                }
                                // NODES: green = positioned attach point (moved off the model
                                // origin: rotor/skid/seat/tail/hardpoint), grey = origin/structural.
                                for (i, b) in p.rig.iter().enumerate() {
                                    let t = [b.world_bind[3][0], b.world_bind[3][1], b.world_bind[3][2]];
                                    let off_origin = t[0].abs() + t[1].abs() + t[2].abs() > 0.05;
                                    let color = if off_origin {
                                        [0.30, 1.0, 0.45, 0.9]
                                    } else {
                                        [0.6, 0.6, 0.7, 0.5]
                                    };
                                    cards.push(mercs2_engine::particles::GlowCard {
                                        pos: node_pos[i],
                                        size: (p.radius * 0.04).clamp(0.02, 0.4),
                                        color,
                                    });
                                }
                            }

                            // ---- INTERACTION HARDPOINTS: big, unmistakable, and at their EDITED
                            // position. These are what the player touches (the seat is the ENTRY
                            // point) -- so they must sit ON the new model, not where the donor's were.
                            if show_hardpoints && eff == Workbench::Mods {
                                for (i, b) in p.rig.iter().enumerate() {
                                    let Some(n) = hp_names.get(&b.name_hash) else { continue };
                                    if !n.starts_with("hp_") {
                                        continue;
                                    }
                                    let base = [b.world_bind[3][0], b.world_bind[3][1], b.world_bind[3][2]];
                                    let pos = hp_edits.get(&i).copied().unwrap_or(base);
                                    let is_seat = n.contains("seat");
                                    let color = if hp_selected == Some(i) {
                                        [1.0, 0.25, 0.9, 1.0]      // magenta = selected
                                    } else if is_seat {
                                        [1.0, 0.85, 0.15, 0.95]    // amber = the ENTRY point
                                    } else {
                                        [0.2, 0.6, 1.0, 0.8]       // blue = other hardpoint
                                    };
                                    cards.push(mercs2_engine::particles::GlowCard {
                                        pos,
                                        size: (p.radius * (if is_seat { 0.075 } else { 0.055 })).clamp(0.05, 0.7),
                                        color,
                                    });
                                    // A moved hardpoint gets a dotted trail back to where the DONOR
                                    // had it, so the displacement you are applying is visible.
                                    let d = [pos[0] - base[0], pos[1] - base[1], pos[2] - base[2]];
                                    if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > 0.01 {
                                        for st in 1..7 {
                                            let f = st as f32 / 7.0;
                                            cards.push(mercs2_engine::particles::GlowCard {
                                                pos: [base[0] + d[0] * f, base[1] + d[1] * f, base[2] + d[2] * f],
                                                size: (p.radius * 0.012).clamp(0.008, 0.12),
                                                color: [1.0, 0.5, 0.1, 0.5],
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        scene.set_glow_cards(world_scope, &cards);
                    }
                    // Ghost the mesh ONLY while a bone is hovered (in a tree or the mapping grid), so the
                    // highlighted bone reads through it; fully opaque otherwise.
                    scene.set_model_alpha(if hover_skel.is_some() || hovered_bone.is_some() { 0.4 } else { 1.0 });

                    // ── The Level page: what was picked applies, and a layer its worker has read opens. ──
                    if let Some(name) = level_picked.take() {
                        cfg.level = Some(name.clone());
                        if let Err(e) = cfg.save() {
                            status = format!("the level is not saved: {e}");
                        }
                        level_want = Some(name);
                        level_dirty = true;
                    }
                    for a in level_acts.drain(..) {
                        match a {
                            crate::levelpage::LevelAct::Open(hash) => {
                                level_beside_asked.clear();
                                if let Err(e) = level_page.open(hash) {
                                    status = format!("LAYER FAILED: {e}");
                                }
                            }
                            crate::levelpage::LevelAct::GroupBy(g) => {
                                level_page.group = g;
                                cfg.level_group = Some(g.label().to_string());
                                if let Err(e) = cfg.save() {
                                    status = format!("the grouping is not saved: {e}");
                                }
                            }
                            crate::levelpage::LevelAct::Mode(m) => {
                                level_page.map_ui.mode = m;
                                cfg.level_mode = Some(m.label().to_string());
                                if let Err(e) = cfg.save() {
                                    status = format!("the view is not saved: {e}");
                                }
                            }
                            crate::levelpage::LevelAct::State(i) => {
                                level_page.set_state(i);
                                cfg.level_state = level_page.state().map(|s| s.name.clone());
                                if let Err(e) = cfg.save() {
                                    status = format!("the world state is not saved: {e}");
                                }
                            }
                            crate::levelpage::LevelAct::SaveState(name) => match cfg.depot_dir.as_deref() {
                                None => status = "Save state as needs a Depot workspace: choose one in Settings".into(),
                                Some(d) => {
                                    let dir = crate::levelstate::saved_dir(std::path::Path::new(d));
                                    let on = crate::levelpage::shown_layers(&level_page);
                                    let written = level_page.catalog().and_then(Result::ok).map(|c| {
                                        crate::levelstate::write_saved(&dir, &name, &c.level, &on, &c.rows).map(|p| (p, c.level.clone()))
                                    });
                                    match written {
                                        Some(Ok((path, _))) => {
                                            status = format!("saved the world state to {}", path.display());
                                            level_page.save_as.clear();
                                            let kind = crate::levelstate::Kind::Saved(path);
                                            level_page.add_state(crate::levelstate::WorldState { name, kind, on });
                                        }
                                        Some(Err(e)) => status = format!("the world state is not saved: {e}"),
                                        None => status = "the level's layers are still being read".into(),
                                    }
                                }
                            },
                            crate::levelpage::LevelAct::Scrub(name, on) => level_page.scrub(name, on),
                            crate::levelpage::LevelAct::Draft(a) => {
                                use crate::leveldraft::DraftAct;
                                let rebuild = |draft: &crate::leveldraft::Draft, job: &mut Option<_>, open: Option<String>| {
                                    if let (Some(dir), Some(root), Some(layer)) = (&draft.item, &cfg.depot_dir, open) {
                                        *job = Some(crate::leveldraft::spawn(
                                            qm_stack.iter().map(PathBuf::from).collect(),
                                            root.clone(),
                                            dir.clone(),
                                            crate::leveldraft::Job::Rebuild { layer },
                                        ));
                                    }
                                };
                                match a {
                                    DraftAct::Use(dir) => {
                                        level_draft.open(dir.clone());
                                        cfg.level_item = Some(dir);
                                        if let Err(e) = cfg.save() {
                                            status = format!("the draft item is not saved: {e}");
                                        }
                                    }
                                    DraftAct::New(name) => match cfg.depot_dir.as_deref().map(|r| crate::depot::scan(r, None)) {
                                        Some(Ok(ws)) => match crate::depot::create_item(&ws, "", &name, Vec::new()) {
                                            Ok(dir) => {
                                                level_draft.open(dir.clone());
                                                level_draft_ui.forget();
                                                level_draft_ui.new_name.clear();
                                                level_draft_ui.held_name.clear();
                                                cfg.level_item = Some(dir.clone());
                                                if let Err(e) = cfg.save() {
                                                    status = format!("the draft item is not saved: {e}");
                                                }
                                                // The change that asked for the item goes into it.
                                                if let (Some(job), Some(root)) = (level_draft_ui.held.take(), &cfg.depot_dir) {
                                                    status = format!("writing the held change to {name}");
                                                    level_draft_job = Some(crate::leveldraft::spawn(qm_stack.iter().map(PathBuf::from).collect(), root.clone(), dir, job));
                                                }
                                            }
                                            Err(e) => status = format!("no item made: {e}"),
                                        },
                                        Some(Err(e)) => status = format!("the Depot workspace did not read: {e}"),
                                        None => status = "a World edit item needs a Depot workspace: choose one in Settings".into(),
                                    },
                                    DraftAct::Undo | DraftAct::Redo if level_draft_job.is_some() => status = "the draft is still writing".into(),
                                    DraftAct::Undo => match level_draft.undo() {
                                        Ok(()) => rebuild(&level_draft, &mut level_draft_job, layer_view.as_ref().map(|v| v.label.clone())),
                                        Err(e) => status = format!("not undone: {e}"),
                                    },
                                    DraftAct::Redo => match level_draft.redo() {
                                        Ok(()) => rebuild(&level_draft, &mut level_draft_job, layer_view.as_ref().map(|v| v.label.clone())),
                                        Err(e) => status = format!("not redone: {e}"),
                                    },
                                    DraftAct::InDepot(dir) => {
                                        wb = Workbench::Depot;
                                        if let Some(next) = depot_page.apply(crate::depotpage::Act::Select(dir), cfg.depot_dir.as_deref(), qm_names.as_ref()) {
                                            let _ = next;
                                        }
                                    }
                                    DraftAct::Show(layer, entity) => match level_page.named(&layer).map(|l| l.hash) {
                                        Ok(h) => {
                                            level_select_key = mercs2_quartermaster::manifest::bare_hash(&entity);
                                            if let Err(e) = level_page.open(h) {
                                                status = format!("LAYER FAILED: {e}");
                                            }
                                            level_page.board = crate::levelpage::Board::World;
                                            level_page.map_ui.mode = crate::levelmap::Mode::View3d;
                                        }
                                        Err(e) => status = e,
                                    },
                                    DraftAct::NewLayerFrom { from, name, template } => match (&level_draft.item, &cfg.depot_dir) {
                                        (Some(dir), Some(root)) if level_draft_job.is_none() => {
                                            status = format!("putting the additions to {from} in the new layer {name}");
                                            level_draft_ui.new_layer = None;
                                            let job = crate::leveldraft::Job::NewLayerFrom { from, name, template };
                                            level_draft_job = Some(crate::leveldraft::spawn(qm_stack.iter().map(PathBuf::from).collect(), root.clone(), dir.clone(), job));
                                        }
                                        (Some(_), Some(_)) => status = "the draft is still writing the last change".into(),
                                        _ => status = "a new layer needs a World edit item and a Depot workspace".into(),
                                    },
                                    DraftAct::DropHeld => {
                                        level_draft_ui.held = None;
                                        level_draft_ui.held_name.clear();
                                        status = "the change was not written: no item was named".into();
                                    }
                                    DraftAct::SwitchWithJob { layer, mission } => match (&level_draft.item, &cfg.depot_dir) {
                                        (Some(dir), Some(root)) => match crate::leveldraft::switch_with_job(&crate::leveldraft::read_item(root, dir), &layer, &mission) {
                                            Ok(snap) => {
                                                level_draft.wrote(snap);
                                                level_draft_ui.forget();
                                                status = format!("{layer} goes on when {mission} completes");
                                            }
                                            Err(e) => status = format!("not switched: {e}"),
                                        },
                                        _ => status = "a switch needs a World edit item and a Depot workspace".into(),
                                    },
                                    DraftAct::CopyToShipment(dir) => {
                                        status = match copy_to_shipment(&mut qm, qm_names.as_ref(), cfg.depot_dir.as_deref(), &dir) {
                                            Ok(s) => s,
                                            Err(e) => format!("not copied: {e}"),
                                        };
                                        level_draft_ui.forget();
                                    }
                                }
                                level_page.set_draft(draft_info(&level_draft, cfg.depot_dir.as_deref()));
                            }
                            crate::levelpage::LevelAct::Recheck => {
                                level_page.want_state = level_page.state().map(|s| s.name.clone());
                                level_page.forget();
                                level_page.set_draft(draft_info(&level_draft, cfg.depot_dir.as_deref()));
                            }
                            crate::levelpage::LevelAct::AddDraft(on) => level_page.set_add_draft(on),
                            crate::levelpage::LevelAct::NewLayer { name, template, model } => {
                                let doing = format!("starting layer {name} in the draft with {model}");
                                let job = crate::leveldraft::Job::Add { layer: name, template: Some(template), model, pos: cam_target.to_array(), yaw: 0.0 };
                                let wads = qm_stack.iter().map(PathBuf::from).collect();
                                match crate::leveldraft::submit(&level_draft, cfg.depot_dir.as_deref(), wads, level_draft_job.is_some(), job, &mut level_draft_ui) {
                                    Ok(Some(rx)) => {
                                        level_draft_job = Some(rx);
                                        status = doing;
                                    }
                                    Ok(None) => status = "name the World edit item this layer goes into".into(),
                                    Err(e) => status = e,
                                }
                            }
                            crate::levelpage::LevelAct::ShowLifecycle(l) => {
                                level_page.show_lifecycle(l);
                                level_page.board = crate::levelpage::Board::World;
                            }
                            crate::levelpage::LevelAct::Compare(x, y) => {
                                if let Some(src) = &level_shown {
                                    level_compare_ui.compare(&level_page, src, x, y);
                                }
                                level_page.board = crate::levelpage::Board::Compare;
                            }
                            crate::levelpage::LevelAct::Board(b) => level_page.board = b,
                            crate::levelpage::LevelAct::CloseLayer => {
                                let open: Vec<_> = layer_view.take().into_iter().chain(layer_beside.drain(..)).collect();
                                crate::layerview::close_all(open, &mut scene, (&mut world, world_scope), &[]);
                            }
                            crate::levelpage::LevelAct::OpenBeside(hash) => {
                                // The reader opens only the layer asked for last.
                                level_beside_asked.clear();
                                if layer_view.is_some() {
                                    level_beside_asked.insert(hash);
                                }
                                if let Err(e) = level_page.open(hash) {
                                    level_beside_asked.remove(&hash);
                                    status = format!("LAYER FAILED: {e}");
                                }
                            }
                            crate::levelpage::LevelAct::CloseBeside(hash) => {
                                if let Some(i) = layer_beside.iter().position(|v| v.hash == hash) {
                                    let v = layer_beside.remove(i);
                                    let mut others: Vec<&mut crate::layerview::LayerView> = layer_view.iter_mut().chain(layer_beside.iter_mut()).collect();
                                    crate::layerview::teardown_beside(v, &mut others, &mut scene, (&mut world, world_scope), &[]);
                                }
                            }
                            crate::levelpage::LevelAct::Map(crate::levelmap::MapAct::Show3d(lo, hi)) => {
                                let open: Vec<_> = layer_view.take().into_iter().chain(layer_beside.drain(..)).collect();
                                crate::layerview::close_all(open, &mut scene, (&mut world, world_scope), &[]);
                                level_page.map_ui.mode = crate::levelmap::Mode::View3d;
                                cam_target = Vec3::new((lo[0] + hi[0]) / 2.0, 0.0, (lo[1] + hi[1]) / 2.0);
                                cam_dist = ((hi[0] - lo[0]).max(hi[1] - lo[1]) * 1.2).clamp(50.0, 6000.0);
                                cam_pitch = 0.9;
                            }
                            crate::levelpage::LevelAct::Map(crate::levelmap::MapAct::OpenPlace(place, role)) => {
                                level_page.open_place(&place, role.as_deref());
                            }
                            crate::levelpage::LevelAct::Map(crate::levelmap::MapAct::Settings) => {
                                let m = &level_page.map_ui;
                                cfg.level_grids = Some(crate::levelmap::switched(crate::levelmap::grid_labels(), m.grids));
                                cfg.level_lenses = Some(crate::levelmap::switched(crate::levelmap::LENSES, m.lenses));
                                if let Err(e) = cfg.save() {
                                    status = format!("the map's grids and lenses are not saved: {e}");
                                }
                            }
                        }
                    }
                    // The world state in 3D: the level's own archive only, around the camera's target.
                    if level_state_3d && level_on_base {
                        level_world.start(&wadpath, &mut scene);
                        let (shown, resident) = (crate::levelpage::shown_layers(&level_page), crate::levelpage::resident_layers(&level_page));
                        if !shown.is_empty() {
                            level_world.step(&mut scene, &shown, &resident, cam_target);
                        }
                    }
                    let lit = level_state_3d && level_on_base && level_world.ready();
                    if lit != level_world_lit {
                        level_world_lit = lit;
                        if lit {
                            level_world.enter(&mut scene);
                        } else {
                            level_world.leave(&mut scene);
                        }
                    }
                    // The draft's write or rebuild: its undo, and the layer as qm builds it.
                    if let (None, Some(layer), Some(dir), Some(root)) = (&level_draft_job, level_rebuilds.first().cloned(), &level_draft.item, &cfg.depot_dir) {
                        level_rebuilds.remove(0);
                        let job = crate::leveldraft::Job::Rebuild { layer };
                        level_draft_job = Some(crate::leveldraft::spawn(qm_stack.iter().map(PathBuf::from).collect(), root.clone(), dir.clone(), job));
                    }
                    if let Some(rx) = &level_draft_job {
                        match rx.try_recv() {
                            Ok(done) => {
                                level_draft_job = None;
                                level_draft_ui.forget();
                                level_page.set_draft(draft_info(&level_draft, cfg.depot_dir.as_deref()));
                                match done {
                                    Ok(d) => {
                                        if let Some(s) = d.snapshot {
                                            level_draft.wrote(s);
                                            // A write can move swap partners in layers shown beside: each the
                                            // item writes is built again, one job after another.
                                            if let (Some(dir), Some(root)) = (&level_draft.item, &cfg.depot_dir) {
                                                let item = crate::leveldraft::read_item(root, dir);
                                                level_rebuilds.extend(
                                                    layer_beside
                                                        .iter()
                                                        .filter(|b| !b.label.eq_ignore_ascii_case(&d.layer) && crate::leveldraft::touches(&item, &b.label))
                                                        .map(|b| b.label.clone()),
                                                );
                                            }
                                        }
                                        match d.container {
                                            Ok(Some(c)) => {
                                                let templates = layer_templates.get_or_insert_with(|| crate::layerview::Templates::read(&mut w));
                                                // The open layer as built; or a new layer the draft just added,
                                                // opened, in the block its template names.
                                                let template_block = d.new_layer.as_deref().and_then(|t| {
                                                    level_page.catalog().and_then(Result::ok).and_then(|c| c.block_named(t))
                                                });
                                                // The view to rebuild: the open layer, or one shown beside it.
                                                let beside_at = layer_beside.iter().position(|b| b.label.eq_ignore_ascii_case(&d.layer));
                                                let (hash, block, key) = match (&layer_view, beside_at, template_block) {
                                                    (Some(v), _, _) if v.label.eq_ignore_ascii_case(&d.layer) => (Some(v.hash), v.block, v.selected.map(|i| v.entities[i].key)),
                                                    (_, Some(j), _) => (Some(layer_beside[j].hash), layer_beside[j].block, None),
                                                    (_, None, Some(block)) => (Some(mercs2_formats::hash::pandemic_hash_m2(&d.layer)), block, None),
                                                    _ => (None, 0, None),
                                                };
                                                let read = match (templates, hash) {
                                                    (Ok(t), Some(hash)) => Some(crate::layerview::LayerView::read(hash, d.layer.clone(), block, &c, t)),
                                                    (Err(e), Some(_)) => Some(Err(format!("the world's templates: {e}"))),
                                                    (_, None) => None,
                                                };
                                                match read {
                                                    Some(Ok(mut nv)) => {
                                                        nv.selected = key.and_then(|k| nv.entities.iter().position(|e| e.key == k));
                                                        let old = match beside_at {
                                                            Some(j) if layer_view.as_ref().is_none_or(|v| !v.label.eq_ignore_ascii_case(&d.layer)) => Some(layer_beside.remove(j)),
                                                            _ => layer_view.take(),
                                                        };
                                                        let to_beside = old.as_ref().is_some_and(|o| layer_view.as_ref().is_some_and(|v| v.hash != o.hash));
                                                        if let Some(old) = old {
                                                            // The new view draws what the old one loaded: it stays, and the new
                                                            // view unloads it.
                                                            let mut others: Vec<&mut crate::layerview::LayerView> =
                                                                std::iter::once(&mut nv).chain(layer_view.iter_mut()).chain(layer_beside.iter_mut()).collect();
                                                            crate::layerview::teardown_beside(old, &mut others, &mut scene, (&mut world, world_scope), &[]);
                                                        }
                                                        status = format!("layer {} as the draft builds it", d.layer);
                                                        if to_beside {
                                                            layer_beside.push(nv);
                                                        } else {
                                                            layer_view = Some(nv);
                                                        }
                                                    }
                                                    Some(Err(e)) => status = format!("LAYER FAILED: {e}"),
                                                    None => {}
                                                }
                                            }
                                            Ok(None) => {}
                                            Err(e) => status = format!("qm does not build the draft's {}: {e}", d.layer),
                                        }
                                    }
                                    Err(e) => status = format!("the draft is not written: {e}"),
                                }
                            }
                            Err(std::sync::mpsc::TryRecvError::Empty) => {}
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                level_draft_job = None;
                                status = "the draft's writer stopped before it finished".into();
                            }
                        }
                    }
                    // A layer read after the page was left does not take the viewport from the next one.
                    if let Some(read) = level_page.poll().filter(|_| wb == Workbench::Level) {
                        let templates = layer_templates.get_or_insert_with(|| crate::layerview::Templates::read(&mut w));
                        let beside = read.as_ref().ok().is_some_and(|o| level_beside_asked.remove(&o.layer.hash)) && layer_view.is_some();
                        let opened = read.and_then(|o| match templates {
                            Ok(t) => crate::layerview::LayerView::read(o.layer.hash, o.layer.label.clone(), o.layer.block, &o.container, t)
                                .map_err(|e| format!("{}: {e}", o.layer.label)),
                            Err(e) => Err(format!("the world's templates: {e}")),
                        });
                        match opened {
                            // A layer asked for beside the open one joins the view; the camera stays.
                            Ok(v) if beside => {
                                status = format!("layer {} beside {}: {} entities", v.label, layer_view.as_ref().map_or("", |a| a.label.as_str()), v.entities.len());
                                if !layer_beside.iter().any(|b| b.hash == v.hash) && layer_view.as_ref().is_none_or(|a| a.hash != v.hash) {
                                    layer_beside.push(v);
                                }
                            }
                            Ok(mut v) => {
                                // Another layer opened: the old one goes, the ones beside stay (or the
                                // new one, if it was beside, takes its place).
                                if let Some(i) = layer_beside.iter().position(|b| b.hash == v.hash) {
                                    let dup = layer_beside.remove(i);
                                    let mut others: Vec<&mut crate::layerview::LayerView> = layer_view.iter_mut().chain(layer_beside.iter_mut()).collect();
                                    crate::layerview::teardown_beside(dup, &mut others, &mut scene, (&mut world, world_scope), &[]);
                                }
                                if let Some(old) = layer_view.take() {
                                    let mut others: Vec<&mut crate::layerview::LayerView> = layer_beside.iter_mut().collect();
                                    crate::layerview::teardown_beside(old, &mut others, &mut scene, (&mut world, world_scope), &[]);
                                }
                                if let Some(p) = preview.take() {
                                    world.despawn(p.entity).ok();
                                    scene.forget_entity(p.scope, p.entity);
                                    if donor_ref.map(|(h, _)| h) != Some(p.hash) {
                                        scene.unload_model(p.scope, p.hash);
                                    }
                                }
                                face = None;
                                tex_view = None;
                                (cam_target, cam_dist) = v.framing();
                                let linked = v.entities.iter().filter(|e| e.link.is_some()).count();
                                status = format!("layer {}: {} entities, {} models, {linked} linked", v.label, v.entities.len(), v.models.len());
                                // A layer the draft edits shows as qm builds it.
                                if let (Some(dir), Some(root), None) = (&level_draft.item, &cfg.depot_dir, &level_draft_job) {
                                    let item = crate::leveldraft::read_item(root, dir);
                                    if crate::leveldraft::touches(&item, &v.label) {
                                        let job = crate::leveldraft::Job::Rebuild { layer: v.label.clone() };
                                        level_draft_job = Some(crate::leveldraft::spawn(qm_stack.iter().map(PathBuf::from).collect(), root.clone(), dir.clone(), job));
                                    }
                                }
                                if let Some(k) = level_select_key.take() {
                                    v.selected = v.entities.iter().position(|e| e.key == k);
                                    v.follow = true;
                                }
                                layer_view = Some(v);
                            }
                            Err(e) => status = format!("LAYER FAILED: {e}"),
                        }
                    }
                    // ── The open layer: a model opened since leaves it, its row's picks and framing
                    // apply, and its models load a few a frame. ──
                    if preview.is_some() && (layer_view.is_some() || !layer_beside.is_empty()) {
                        let keep: Vec<u32> = preview.iter().map(|p| p.hash).chain(donor_ref.map(|(h, _)| h)).collect();
                        let open: Vec<_> = layer_view.take().into_iter().chain(layer_beside.drain(..)).collect();
                        crate::layerview::close_all(open, &mut scene, (&mut world, world_scope), &keep);
                    }
                    // ── The open effect: anything else opened since, or leaving its tab, closes it;
                    // its transport applies. ──
                    if preview.is_some() || layer_view.is_some() || !(wb == Workbench::Inspect && kind == Kind::Effect) {
                        if let Some(v) = vfx_view.take() {
                            v.close(&mut scene);
                        }
                    }
                    if let Some(v) = &mut vfx_view {
                        for a in vfx_acts.drain(..) {
                            if let Err(e) = v.act(a, &vfx_rects, &mut scene) {
                                status = format!("EFFECT FAILED: {}: {e}", v.label);
                            }
                        }
                        v.frame(dt, &mut scene);
                    }
                    vfx_acts.clear();
                    let picked = viewport_click.take();
                    if wb == Workbench::Live {
                        if picked.is_some() {
                            crate::live::click(&mut live_page);
                        }
                        live_page.step_mirror(&mut scene, &mut w, &wadpath);
                    }
                    // The viewport's changes for the draft, each with what the status line says while it writes.
                    let mut draft_jobs: Vec<(crate::leveldraft::Job, String)> = Vec::new();
                    // One loading budget this frame for the open layer and those beside it.
                    let layer_until = std::time::Instant::now() + crate::layerview::STEP_BUDGET;
                    // A click on an entity of a layer shown beside makes that layer the open one.
                    if let (Some((x, y)), Some(active)) = (picked.filter(|_| wb == Workbench::Level && tex_view.is_none()), &layer_view) {
                        let on_map = level_page.board != crate::levelpage::Board::World || level_page.map_ui.mode.flat();
                        let aspect = scene.size.width as f32 / scene.size.height.max(1) as f32;
                        let vp = crate::layerview::view_proj(cam_target - dir_from(cam_yaw, cam_pitch) * cam_dist, cam_target, aspect);
                        let ppp = scene.size.width as f32 / layer_screen.x.max(1.0);
                        let at = egui::pos2(x as f32 / ppp, y as f32 / ppp);
                        let hit = (!on_map && crate::layerview::pick(&active.entities, &level_show, vp, layer_screen, at).is_none())
                            .then(|| layer_beside.iter().enumerate().find_map(|(j, b)| crate::layerview::pick(&b.entities, &level_show, vp, layer_screen, at).map(|i| (j, i))))
                            .flatten();
                        if let Some((j, i)) = hit {
                            let mut b = layer_beside.remove(j);
                            b.selected = Some(i);
                            b.follow = true;
                            if let Some(mut old) = layer_view.replace(b) {
                                old.selected = None;
                                layer_beside.insert(j, old);
                            }
                        }
                    }
                    if let Some(v) = &mut layer_view {
                        let fwd = dir_from(cam_yaw, cam_pitch);
                        let eye = cam_target - fwd * cam_dist;
                        let aspect = scene.size.width as f32 / scene.size.height.max(1) as f32;
                        let vp = crate::layerview::view_proj(eye, cam_target, aspect);
                        let on_map = wb == Workbench::Level && (level_page.board != crate::levelpage::Board::World || level_page.map_ui.mode.flat());
                        if let Some((x, y)) = picked.filter(|_| tex_view.is_none() && wb != Workbench::Depot && !on_map) {
                            let ppp = scene.size.width as f32 / layer_screen.x.max(1.0);
                            if let Some(i) = crate::layerview::pick(&v.entities, &level_show, vp, layer_screen, egui::pos2(x as f32 / ppp, y as f32 / ppp)) {
                                v.selected = Some(i);
                                v.follow = true;
                            }
                        }
                        for a in layer_acts.drain(..) {
                            match a {
                                crate::layerview::LayerAct::Select(i) => {
                                    v.selected = Some(i);
                                    if let Some((c, d)) = v.frame_entity(i) {
                                        cam_target = c;
                                        cam_dist = d;
                                    }
                                }
                                crate::layerview::LayerAct::ParentsAwake(on) => v.set_parents_awake(on, &mut scene, (&mut world, world_scope)),
                                crate::layerview::LayerAct::Edit { key, put, with } => {
                                    let doing = match with.len() {
                                        0 => format!("writing the move of 0x{key:08X} to the draft"),
                                        n => format!("writing the move of 0x{key:08X} and {n} swap partner(s) to the draft"),
                                    };
                                    let job = crate::leveldraft::Job::Edit { layer: v.label.clone(), key, put, with };
                                    draft_jobs.push((job, doing));
                                }
                                crate::layerview::LayerAct::Drop { key, pos, quat, with } => {
                                    let job = crate::leveldraft::Job::Drop { layer: v.label.clone(), key, pos, quat, with };
                                    draft_jobs.push((job, format!("standing 0x{key:08X} on the ground in the draft")));
                                }
                                crate::layerview::LayerAct::Add { model, new_layer } => {
                                    let (layer, template) = match new_layer {
                                        Some(name) => (name, Some(v.label.clone())),
                                        None => (v.label.clone(), None),
                                    };
                                    let doing = format!("adding {model} to {layer} in the draft");
                                    draft_jobs.push((crate::leveldraft::Job::Add { layer, template, model, pos: cam_target.to_array(), yaw: 0.0 }, doing));
                                }
                            }
                        }
                        // The selection's swap partners, from every layer the map read, found again when the
                        // selection changes (and once the map has read, if it had not).
                        if wb == Workbench::Level && v.partners.as_ref().map(|p| p.0) != v.selected {
                            v.partners = match (v.selected, level_page.map().and_then(Result::ok), level_page.catalog().and_then(Result::ok)) {
                                (Some(i), Some(m), Some(c)) => {
                                    let list = m
                                        .partners(v.hash, v.entities[i].key)
                                        .into_iter()
                                        .map(|(h, s)| {
                                            let name = c.rows.iter().find(|r| r.hash == h).and_then(|r| r.name.clone());
                                            crate::layerview::Partner {
                                                named: name.is_some(),
                                                layer: name.unwrap_or_else(|| format!("0x{h:08X}")),
                                                key: s.key,
                                                stored: s.stored,
                                                quat: s.quat,
                                                on: true,
                                            }
                                        })
                                        .collect();
                                    Some((i, list))
                                }
                                _ => None,
                            };
                        }
                        v.set_show(level_show, &mut scene, world_scope);
                        if let Some(Ok(t)) = &layer_templates {
                            v.step_until(layer_until, &mut w, &mut scene, (&mut world, world_scope), t, &index);
                        }
                        if let Some((c, d)) = v.take_reframe() {
                            cam_target = c;
                            cam_dist = d;
                        }
                    }
                    // The layers beside the open one load within what the frame's budget leaves.
                    for b in &mut layer_beside {
                        b.set_show(level_show, &mut scene, world_scope);
                        if let Some(Ok(t)) = &layer_templates {
                            b.step_until(layer_until, &mut w, &mut scene, (&mut world, world_scope), t, &index);
                        }
                    }
                    for (job, doing) in draft_jobs {
                        let wads = qm_stack.iter().map(PathBuf::from).collect();
                        match crate::leveldraft::submit(&level_draft, cfg.depot_dir.as_deref(), wads, level_draft_job.is_some(), job, &mut level_draft_ui) {
                            Ok(Some(rx)) => {
                                level_draft_job = Some(rx);
                                status = doing;
                            }
                            Ok(None) => status = "name the World edit item this change goes into".into(),
                            Err(e) => status = e,
                        }
                    }
                    // ── The Depot's layer: what the open world item builds, framed on what the
                    // build changes and then on the selected record, its models loading a few a
                    // frame. A world item drops the Depot's model; any other item drops the layer. ──
                    if wb == Workbench::Depot {
                        // A texture preview's still render: the wearer its preview asked for this
                        // frame, drawn by the engine the frame after the spinner for it showed.
                        let want = depot_page.tex.want.borrow_mut().take();
                        if let Some(want) = want.filter(|want| depot_page.tex.shot_id().as_deref() != Some(want.id.as_str())) {
                            if shot_waiting.as_deref() == Some(want.id.as_str()) {
                                shot_waiting = None;
                                let shot = texture_shot(&mut w, &mut scene, (&mut shot_world, shot_scope), &mut shot_drawn, &want, qm_names.as_ref());
                                depot_page.tex.set_shot(shot);
                            } else {
                                shot_waiting = Some(want.id.clone());
                            }
                        }
                        // An effect item's effect, run by the retail sim in the Depot's world from the
                        // atlas its build draws; the camera frames it when another item or
                        // contribution opens.
                        match depot_page.fx_want() {
                            None => {
                                if let Some((_, _, v)) = depot_vfx.take() {
                                    v.close(&mut scene);
                                }
                            }
                            Some(want) if depot_vfx.as_ref().is_none_or(|(id, _, _)| *id != want.id) && depot_vfx_failed.as_deref() != Some(want.id.as_str()) => {
                                let fresh = depot_vfx.as_ref().is_none_or(|(_, frame, _)| *frame != want.frame);
                                if let Some((_, _, old)) = depot_vfx.take() {
                                    old.close(&mut scene);
                                }
                                let opened = start_depot_fx(&mut scene, depot_scope, &want, (&mut depot_vfx_atlas, &mut depot_vfx_rects));
                                match opened {
                                    Ok(v) => {
                                        if fresh {
                                            (cam_target, cam_dist) = v.framing();
                                        }
                                        depot_vfx_failed = None;
                                        if let Some(t) = depot_vfx_seek.take() {
                                            depot_vfx_acts.push(crate::vfxview::VfxAct::Seek(t));
                                        }
                                        depot_vfx = Some((want.id, want.frame, v));
                                    }
                                    Err(e) => {
                                        depot_page.status = Some(Err(format!("{}: {e}", want.label)));
                                        depot_vfx_failed = Some(want.id);
                                    }
                                }
                            }
                            Some(_) => {}
                        }
                        match &mut depot_vfx {
                            Some((_, _, v)) => {
                                for a in depot_vfx_acts.drain(..) {
                                    if let Err(e) = v.act(a, &depot_vfx_rects, &mut scene) {
                                        depot_page.status = Some(Err(format!("{}: {e}", v.label)));
                                    }
                                }
                                v.frame(dt, &mut scene);
                                depot_page.fx.live.set(Some(crate::depotfx::Live {
                                    time: v.time,
                                    span: v.measure.span,
                                    particles: v.live,
                                    paused: v.paused,
                                    speed: v.speed,
                                    travel: v.travel,
                                    chosen: v.chosen,
                                }));
                            }
                            None => {
                                depot_vfx_acts.clear();
                                depot_page.fx.live.set(None);
                            }
                        }
                        // An animation item's clip, played on the hero its preview chose (loaded as
                        // the Depot's model), and a replace's shipped clip on a copy of the hero
                        // beside it, on one clock.
                        match depot_page.anim_want(qm_names.as_ref()) {
                            None => {
                                if let Some(a) = depot_anim.take() {
                                    a.close((&mut depot_world, depot_scope), &mut scene, depot_preview.as_ref());
                                }
                                depot_anim_hero_asked = None;
                            }
                            Some(want) => match depot_preview.as_ref().filter(|p| p.hash == want.hero) {
                                None => {
                                    if let Some(a) = depot_anim.take() {
                                        a.close((&mut depot_world, depot_scope), &mut scene, depot_preview.as_ref());
                                    }
                                    if depot_anim_hero_asked != Some(want.hero) {
                                        depot_anim_hero_asked = Some(want.hero);
                                        actions.push(Act::DepotLoadModel(want.hero, want.hero_label.clone()));
                                    }
                                }
                                Some(p) if depot_anim.as_ref().is_none_or(|a| a.id != want.id) => {
                                    let old = depot_anim.take();
                                    let same_clip = old.as_ref().filter(|a| a.clip_id == want.clip_id);
                                    let (time, playing, looping) = same_clip.map_or((0.0, true, true), |a| (a.time, a.playing, a.looping));
                                    if let Some(a) = old {
                                        a.close((&mut depot_world, depot_scope), &mut scene, Some(p));
                                    }
                                    let bind = |(clip, trnm): &(std::sync::Arc<Vec<u8>>, std::sync::Arc<Vec<u8>>), whose: &str| {
                                        ClipAnim::from_sources(clip, trnm, &p.hier, want.name_hash).map_err(|e| format!("{whose} {}: {e}", want.label))
                                    };
                                    let yours = want.yours.as_ref().map(|s| bind(s, "your"));
                                    let shipped = want.shipped.as_ref().map(|s| {
                                        let clip = bind(s, "the shipped");
                                        let at = Vec3::new(p.radius * 1.2, 0.0, 0.0);
                                        let e = depot_world.spawn((
                                            Transform::from_translation(at),
                                            ModelRef { model: p.hash },
                                            AnimState::default(),
                                            SkinPalette { mats: p.bind.clone() },
                                        ));
                                        if let Some(rs) = scene.entity_render_state(p.scope, p.entity).cloned() {
                                            scene.set_entity_render_state(p.scope, e, rs);
                                        }
                                        if cam_is_depot {
                                            cam_target = p.center + Vec3::new(p.radius * 0.6, 0.0, 0.0);
                                            cam_dist = (p.radius * 3.6).clamp(1.5, 15000.0);
                                        }
                                        (clip, e)
                                    });
                                    depot_anim = Some(DepotAnim {
                                        id: want.id,
                                        clip_id: want.clip_id,
                                        label: want.label,
                                        hero: want.hero,
                                        yours,
                                        shipped,
                                        time,
                                        playing,
                                        looping,
                                    });
                                }
                                Some(_) => {}
                            },
                        }
                        match (&mut depot_anim, depot_preview.as_ref()) {
                            (Some(a), Some(p)) if p.hash == a.hero => {
                                for act in depot_anim_acts.drain(..) {
                                    a.act(act);
                                }
                                if a.playing {
                                    (a.time, a.playing) = advance_clip(a.time, dt, a.duration(), a.looping);
                                }
                                if let Some(Ok(ca)) = &a.yours {
                                    let mats = clip_palette(p, ca, a.time.min(ca.clip.duration), &[]);
                                    let _ = depot_world.insert_one(p.entity, SkinPalette { mats });
                                }
                                if let Some((Ok(ca), e)) = &a.shipped {
                                    let mats = clip_palette(p, ca, a.time.min(ca.clip.duration), &[]);
                                    let _ = depot_world.insert_one(*e, SkinPalette { mats });
                                }
                                depot_page.anim.live.replace(Some(a.live()));
                            }
                            _ => {
                                depot_anim_acts.clear();
                                depot_page.anim.live.replace(None);
                            }
                        }
                        let world_open = depot_page
                            .viewport_item()
                            .is_some_and(|i| crate::depotworld::draws(i) || crate::depottiny::of(i).is_some());
                        let layer_open = depot_page.layer_open();
                        let terrain_open = depot_page.viewport_item().is_some_and(|i| crate::depotworld::terrain(i).is_some());
                        if world_open {
                            if let Some(p) = depot_preview.take() {
                                depot_world.despawn(p.entity).ok();
                                scene.forget_entity(p.scope, p.entity);
                                scene.unload_model(p.scope, p.hash);
                            }
                        }
                        if !layer_open {
                            if let Some(d) = depot_layer.take() {
                                d.view.teardown(&mut scene, (&mut depot_world, depot_scope), &[]);
                            }
                        }
                        // The stand-in: the model qm builds, its intact or ruined part, at its cell's
                        // centre, on the textures its materials name.
                        let want_tiny = depot_page.stand_in_view();
                        if want_tiny.is_none() || !world_open {
                            if let Some((_, hash, e)) = depot_tiny.take() {
                                depot_world.despawn(e).ok();
                                scene.forget_entity(depot_scope, e);
                                scene.unload_model(depot_scope, hash);
                            }
                        }
                        let fresh_tiny = want_tiny.filter(|v| {
                            depot_tiny.as_ref().is_none_or(|(id, _, _)| *id != v.id) && depot_tiny_failed.as_deref() != Some(v.id.as_str())
                        });
                        if let Some(v) = fresh_tiny {
                            match crate::depottiny::stand_in_mesh(&v.after.built.model, v.ruined, v.tint) {
                                Ok((verts, indices, draws)) => {
                                    let mut textures: TexMap = HashMap::new();
                                    for h in draws.iter().filter_map(|d| d.diffuse) {
                                        if textures.contains_key(&h) {
                                            continue;
                                        }
                                        if let Some(td) = w.wads.iter_mut().rev().find_map(|x| wad::extract_texture_hires(x, h).ok()) {
                                            textures.insert(h, td);
                                        }
                                    }
                                    let same_item = depot_tiny.as_ref().is_some_and(|(id, _, _)| id.split('|').next() == v.id.split('|').next());
                                    if let Some((_, hash, e)) = depot_tiny.take() {
                                        depot_world.despawn(e).ok();
                                        scene.forget_entity(depot_scope, e);
                                        scene.unload_model(depot_scope, hash);
                                    }
                                    let skin = mesh::SkinData::identity();
                                    scene.load_model(depot_scope, v.hash, &verts, &indices, &draws, &textures, &skin);
                                    let mats = scene.model_rest_palette(depot_scope, v.hash);
                                    let at = Vec3::from(v.centre);
                                    let e = depot_world.spawn((Transform::from_translation(at), ModelRef { model: v.hash }, AnimState::default(), SkinPalette { mats }));
                                    if !same_item {
                                        let radius = verts.iter().map(|vx| Vec3::from(vx.pos).length()).fold(1.0, f32::max);
                                        cam_target = at;
                                        cam_dist = (radius * 2.4).clamp(5.0, 15000.0);
                                    }
                                    depot_tiny_failed = None;
                                    depot_tiny = Some((v.id, v.hash, e));
                                }
                                Err(e) => {
                                    depot_page.status = Some(Err(format!("{}: {e}", v.label)));
                                    depot_tiny_failed = Some(v.id);
                                }
                            }
                        }
                        // The terrain cell: yours or the shipped one, built from its bytes as the game
                        // builds a cell, at the placement that puts it in the world.
                        let want_terrain = if terrain_open { depot_page.terrain_view() } else { None };
                        if !terrain_open {
                            if let Some((_, hash, e)) = depot_terrain.take() {
                                depot_world.despawn(e).ok();
                                scene.forget_entity(depot_scope, e);
                                scene.unload_model(depot_scope, hash);
                            }
                        }
                        let fresh_terrain = want_terrain.filter(|v| {
                            depot_terrain.as_ref().is_none_or(|(id, _, _)| *id != v.id) && depot_terrain_failed.as_deref() != Some(v.id.as_str())
                        });
                        if let Some(v) = fresh_terrain {
                            let templates = layer_templates.get_or_insert_with(|| crate::layerview::Templates::read(&mut w));
                            let built = match templates {
                                Ok(t) => {
                                    let fade = t.terrain_fade(v.parent);
                                    let mut failed = Vec::new();
                                    w.wads
                                        .iter_mut()
                                        .rev()
                                        .find_map(|x| {
                                            mercs2_engine::game_world::terrainmesh_from_container(x, v.hash, &v.container, v.pos, fade, &|h| {
                                                scene.has_terrain_view(depot_scope, h)
                                            })
                                            .map_err(|e| failed.push(e))
                                            .ok()
                                        })
                                        .ok_or_else(|| failed.join("; "))
                                }
                                Err(e) => Err(format!("the world's templates: {e}")),
                            };
                            match built {
                                Ok(m) => {
                                    let same_item = depot_terrain.as_ref().is_some_and(|(id, _, _)| id.split('|').next() == v.id.split('|').next());
                                    if let Some((_, hash, e)) = depot_terrain.take() {
                                        depot_world.despawn(e).ok();
                                        scene.forget_entity(depot_scope, e);
                                        scene.unload_model(depot_scope, hash);
                                    }
                                    let radius = m.verts.iter().map(|vx| (Vec3::from(vx.pos) - Vec3::from(v.pos)).length()).fold(1.0, f32::max);
                                    scene.load_terrain_model(depot_scope, m.hash, &m.verts, &m.indices, &m.draws, &m.textures, &m.skin);
                                    let mats = scene.model_rest_palette(depot_scope, m.hash);
                                    let e = depot_world.spawn((Transform::IDENTITY, ModelRef { model: m.hash }, AnimState::default(), SkinPalette { mats }));
                                    if !same_item {
                                        cam_target = Vec3::from(v.pos);
                                        cam_dist = (radius * 2.4).clamp(5.0, 15000.0);
                                    }
                                    depot_terrain_failed = None;
                                    depot_terrain = Some((v.id, m.hash, e));
                                }
                                Err(e) => {
                                    depot_page.status = Some(Err(format!("{}: {e}", v.label)));
                                    depot_terrain_failed = Some(v.id);
                                }
                            }
                        }
                        let want = depot_page.world_view();
                        let fresh = want.filter(|v| {
                            depot_layer.as_ref().is_none_or(|d| d.shown.id != v.id) && depot_layer_failed.as_deref() != Some(v.id.as_str())
                        });
                        if let Some(v) = fresh {
                            let templates = layer_templates.get_or_insert_with(|| crate::layerview::Templates::read(&mut w));
                            let read = match templates {
                                Ok(t) => crate::layerview::LayerView::read(0, v.label.clone(), 0, &v.block, t),
                                Err(e) => Err(format!("the world's templates: {e}")),
                            };
                            match read {
                                Ok(lv) => {
                                    let same_item = depot_layer.as_ref().is_some_and(|d| d.shown.frame == v.frame);
                                    if let Some(old) = depot_layer.take() {
                                        let keep: Vec<u32> = lv.models.keys().copied().collect();
                                        old.view.teardown(&mut scene, (&mut depot_world, depot_scope), &keep);
                                    }
                                    if !same_item {
                                        (cam_target, cam_dist) = crate::depotworld::framing(&lv, &v.marked);
                                    }
                                    depot_layer_failed = None;
                                    depot_layer = Some(DepotLayer { view: lv, shown: v, focus: None });
                                }
                                Err(e) => {
                                    depot_page.status = Some(Err(format!("{}: {e}", v.label)));
                                    depot_layer_failed = Some(v.id);
                                }
                            }
                        } else if let (Some(d), Some(v)) = (&mut depot_layer, depot_page.world_view()) {
                            if d.shown.id == v.id {
                                d.shown.focus = v.focus;
                            }
                        }
                        // A click on an entity selects its record (or, for an `edit_world`, finds it in
                        // the layer's entity list).
                        let clicked = match (&depot_layer, picked) {
                            (Some(d), Some((x, y))) => {
                                let eye = cam_target - dir_from(cam_yaw, cam_pitch) * cam_dist;
                                let aspect = scene.size.width as f32 / scene.size.height.max(1) as f32;
                                let vp = crate::layerview::view_proj(eye, cam_target, aspect);
                                let ppp = scene.size.width as f32 / layer_screen.x.max(1.0);
                                crate::layerview::pick(&d.view.entities, &crate::layerview::Show::default(), vp, layer_screen, egui::pos2(x as f32 / ppp, y as f32 / ppp))
                                    .map(|i| d.view.entities[i].key)
                            }
                            _ => None,
                        };
                        if let Some(act) = clicked.and_then(|k| depot_page.world_pick(k)) {
                            depot_page.apply(act, cfg.depot_dir.as_deref(), qm_names.as_ref());
                        }
                        if let Some(d) = &mut depot_layer {
                            if d.shown.focus != d.focus {
                                d.focus = d.shown.focus;
                                let at = d.focus.and_then(|k| d.view.entities.iter().position(|e| e.key == k));
                                d.view.selected = at;
                                if let Some((c, dist)) = at.and_then(|i| d.view.frame_entity(i)) {
                                    cam_target = c;
                                    cam_dist = dist;
                                }
                            }
                            if let Some(Ok(t)) = &layer_templates {
                                d.view.step(&mut w, &mut scene, (&mut depot_world, depot_scope), t, &index);
                            }
                            if let Some((c, dist)) = d.view.take_reframe() {
                                cam_target = c;
                                cam_dist = dist;
                            }
                        }
                    }
                    // ── Session log: record `status` whenever it CHANGED this frame. Runs after the
                    // action processor, so a click and the outcome it produced land on one line.
                    if status != last_status {
                        push_log(&mut log, start.elapsed().as_secs_f32(), &status);
                        last_status.clear();
                        last_status.push_str(&status);
                    }

                    // The open movie's frame, drawn ahead of the window's frame into the texture the GUI shows.
                    if let Some(v) = movie_view.as_mut().filter(|_| wb == Workbench::Inspect && kind == Kind::UiGfx) {
                        v.render(scene.device(), scene.queue(), &mut gui, &mut w);
                    }
                    // ── Render: plate view + empty viewport go through the menu path (shell
                    // plate backdrop); anything loaded renders the world. The GUI paints through
                    // the engine's overlay hook either way. ──
                    let mut overlay = |d: &wgpu::Device,
                                       q: &wgpu::Queue,
                                       e: &mut wgpu::CommandEncoder,
                                       v: &wgpu::TextureView,
                                       s: [u32; 2]| {
                        gui.paint(d, q, e, v, s);
                    };
                    // `--ui-state`: once the window has settled, the next frame presented is read back.
                    if let Some((_, frames)) = capture_to.as_mut() {
                        if *frames > 0 {
                            *frames -= 1;
                        } else if !capture_asked {
                            if let Err(e) = scene.request_capture() {
                                eprintln!("--ui-state: {e}");
                                std::process::exit(2);
                            }
                            capture_asked = true;
                        }
                    }
                    let r = if wb == Workbench::Live {
                        match live_page.frame.filter(|_| live_page.mirror.ready()) {
                            Some(f) => {
                                scene.set_view(f.view.matrix(), crate::live_cam::NEAR, crate::live_cam::FAR);
                                scene.set_view_shift(f.shift);
                                scene.set_shadow(f.view.target.into(), [-0.45, -1.0, -0.35], (f.view.eye.distance(f.view.target) * 1.5).clamp(18.0, 400.0));
                                scene.render_with(live_page.mirror.scope, &live_page.mirror.world, Some(&mut overlay))
                            }
                            None => scene.render_menu_with(t, Some(&mut overlay)),
                        }
                    } else if wb == Workbench::Depot {
                        // The Depot's own world, when an open item shows a model.
                        if depot_page.viewport_item().is_some()
                            && (depot_preview.is_some() || depot_layer.is_some() || depot_terrain.is_some() || depot_tiny.is_some() || depot_vfx.is_some())
                        {
                            let fwd = dir_from(cam_yaw, cam_pitch);
                            let view = Mat4::look_at_lh(cam_target - fwd * cam_dist, cam_target, Vec3::Y);
                            scene.set_view(view, 0.05, 40000.0);
                            scene.set_shadow(cam_target.into(), [-0.45, -1.0, -0.35], (cam_dist * 1.5).clamp(4.0, 400.0));
                            scene.render_with(depot_scope, &depot_world, Some(&mut overlay))
                        } else {
                            scene.render_menu_with(t, Some(&mut overlay))
                        }
                    } else if level_state_3d && level_world.ready() {
                        // The Level page's world state in 3D.
                        let fwd = dir_from(cam_yaw, cam_pitch);
                        let view = Mat4::look_at_lh(cam_target - fwd * cam_dist, cam_target, Vec3::Y);
                        scene.set_view(view, 0.05, 40000.0);
                        scene.set_shadow(cam_target.into(), [-0.45, -1.0, -0.35], (cam_dist * 1.5).clamp(4.0, 400.0));
                        scene.render_with(level_world.scope, &level_world.world, Some(&mut overlay))
                    } else if tex_view.is_some()
                        // The Level page shows a layer, not the model another page has open, and on the map
                        // no 3D at all.
                        || (wb == Workbench::Level
                            && (layer_view.is_none() || level_page.map_ui.mode.flat() || level_page.board != crate::levelpage::Board::World))
                        || (preview.is_none() && donor_ref.is_none() && layer_view.is_none() && vfx_view.is_none())
                    {
                        scene.render_menu_with(t, Some(&mut overlay))
                    } else {
                        let fwd = dir_from(cam_yaw, cam_pitch);
                        let eye = cam_target - fwd * cam_dist;
                        let view = Mat4::look_at_lh(eye, cam_target, Vec3::Y);
                        scene.set_view(view, 0.05, 40000.0);
                        if let Some(vp) = driving_vp {
                            scene.set_view_shift(crate::live_cam::centre_shift(layer_screen, vp));
                        }
                        scene.set_shadow(
                            cam_target.into(),
                            [-0.45, -1.0, -0.35],
                            (cam_dist * 1.5).clamp(4.0, 400.0),
                        );
                        scene.render_with(world_scope, &world, Some(&mut overlay))
                    };
                    match r {
                        Ok(()) => {}
                        Err(SurfaceError::Lost | SurfaceError::Outdated) => {
                            scene.resize(scene.size)
                        }
                        Err(SurfaceError::Occluded) => {}
                        Err(e) => eprintln!("surface error: {e:?}"),
                    }
                    if let Some(frame) = scene.take_capture() {
                        let (path, _) = capture_to.take().expect("a capture is only asked for with a path");
                        let written = frame.and_then(|f| {
                            crate::texpng::write_png(&path.to_string_lossy(), f.width, f.height, &f.rgba)
                        });
                        match written {
                            Ok(()) => {
                                println!("--ui-state: captured {}", path.display());
                                elwt.exit();
                            }
                            Err(e) => {
                                eprintln!("--ui-state: capture to {}: {e}", path.display());
                                std::process::exit(2);
                            }
                        }
                    }
                }
                _ => {}
            }
            }
            _ => {}
        };
    frame
}

/// Camera forward vector from yaw/pitch (the engine free-fly convention, LH +Y up).
/// Human-readable LOD-tier label for a `state_mask`. Each set bit is an LOD LEVEL — per the mercs1
/// `GetLOD` grammar (`ModelMunge/FlatModel.cpp`: a name digit `d` in `1..4` sets bit `d-1`; the
/// `_small`/`_far`/`_tiny` suffixes are cosmetic art labels the munger never reads), bit 0 = nearest.
/// `0x03` → "L1–L2", `0x70` → "L5–L7", `0x05` → "L1,L3", empty → "—".
fn lod_levels(mask: u8) -> String {
    let levels: Vec<u8> = (0..8u8).filter(|b| mask & (1 << b) != 0).map(|b| b + 1).collect();
    match levels.len() {
        0 => "—".to_string(),
        1 => format!("L{}", levels[0]),
        _ => {
            let (lo, hi) = (levels[0], *levels.last().unwrap());
            if (hi - lo + 1) as usize == levels.len() {
                format!("L{lo}–L{hi}")
            } else {
                levels.iter().map(|l| format!("L{l}")).collect::<Vec<_>>().join(",")
            }
        }
    }
}

/// Draw a crisp VECTOR glyph for a browser category (helicopter / tank / car / boat / jet / …),
/// painted with the egui painter so it stays sharp at any size — the BC-decoded store textures were
/// muddy at 14px. FILLED silhouette style (solid masses read better than outlines at ~15px); thin
/// parts (rotor, gun barrel, skids) are solid bars. Coordinates are centred on the icon (~±8).
fn paint_category_icon(p: &egui::Painter, cat: &str, rect: egui::Rect, col: egui::Color32) {
    use egui::{pos2, Shape, Stroke};
    let c = rect.center();
    // filled convex mass
    let m = |pts: &[(f32, f32)]| {
        let v: Vec<_> = pts.iter().map(|(x, y)| pos2(c.x + x, c.y + y)).collect();
        p.add(Shape::convex_polygon(v, col, Stroke::NONE));
    };
    // solid bar (a thin filled part)
    let bar = |a: (f32, f32), b: (f32, f32), w: f32| {
        p.line_segment([pos2(c.x + a.0, c.y + a.1), pos2(c.x + b.0, c.y + b.1)], Stroke::new(w, col));
    };
    // filled dot
    let dot = |o: (f32, f32), r: f32| p.circle_filled(pos2(c.x + o.0, c.y + o.1), r, col);
    match cat {
        "Helicopter" => {
            bar((-8.0, -4.5), (8.0, -4.5), 1.6); // main rotor
            bar((0.0, -4.5), (0.0, -2.0), 1.4); // mast
            m(&[(-5.5, -2.0), (3.0, -2.0), (3.5, 0.5), (-3.5, 2.0), (-5.5, 0.5)]); // cabin
            bar((3.0, -1.0), (8.0, -0.7), 1.6); // tail boom
            bar((8.0, -0.7), (8.0, -3.0), 1.4); // tail rotor
            bar((-4.0, 3.3), (3.0, 3.3), 1.4); // skid
            bar((-3.0, 2.0), (-3.0, 3.3), 1.2);
            bar((1.5, 1.6), (1.5, 3.3), 1.2);
        }
        "Tank" => {
            m(&[(-8.0, 1.5), (8.0, 1.5), (7.0, 4.0), (-7.0, 4.0)]); // tracks
            m(&[(-7.0, 1.5), (-6.0, -0.5), (6.0, -0.5), (7.0, 1.5)]); // hull
            m(&[(-3.0, -0.5), (-2.5, -3.5), (1.5, -3.5), (2.0, -0.5)]); // turret
            bar((1.5, -2.8), (8.0, -2.8), 1.6); // gun
        }
        "APC" => {
            m(&[(-7.5, 1.0), (-5.5, -2.5), (4.0, -2.5), (7.5, 1.0)]); // hull
            bar((-1.0, -2.5), (-1.0, -4.0), 1.4); // turret stub
            dot((-4.5, 2.5), 1.5);
            dot((0.0, 2.5), 1.5);
            dot((4.5, 2.5), 1.5);
        }
        "Car" | "Vehicle (other)" => {
            m(&[(-7.0, -0.2), (7.0, -0.2), (7.0, 2.0), (-7.0, 2.0)]); // lower body
            m(&[(-3.6, -0.2), (-2.0, -3.2), (3.0, -3.2), (4.0, -0.2)]); // cabin / greenhouse
            dot((-4.0, 2.6), 1.7);
            dot((4.0, 2.6), 1.7);
        }
        "Truck" | "Semi" | "Trailer" | "Towed" => {
            m(&[(-2.0, -4.0), (7.0, -4.0), (7.0, 1.5), (-2.0, 1.5)]); // box
            m(&[(-7.0, -1.0), (-2.0, -1.0), (-2.0, 1.5), (-7.0, 1.5)]); // cab
            dot((-4.5, 2.6), 1.4);
            dot((3.5, 2.6), 1.4);
        }
        "Van" => {
            m(&[(-7.0, -3.5), (5.0, -3.5), (7.0, -0.5), (7.0, 1.5), (-7.0, 1.5)]);
            dot((-4.0, 2.6), 1.4);
            dot((4.0, 2.6), 1.4);
        }
        "Motorcycle" => {
            dot((-4.0, 2.0), 2.4);
            dot((4.0, 2.0), 2.4);
            bar((-4.0, 2.0), (0.0, -1.5), 1.5);
            bar((0.0, -1.5), (4.0, 2.0), 1.5);
            bar((-2.0, -2.5), (1.0, -1.5), 1.3); // handlebar
        }
        "Boat" => {
            m(&[(-8.0, -0.5), (8.0, -0.5), (5.0, 4.0), (-5.0, 4.0)]); // hull
            m(&[(-2.5, -0.5), (-2.5, -3.5), (3.0, -3.5), (3.0, -0.5)]); // cabin
        }
        "Jet" | "VTOL" => {
            m(&[(0.0, -8.0), (1.4, -4.5), (1.1, 4.5), (-1.1, 4.5), (-1.4, -4.5)]); // fuselage
            m(&[(-1.0, -1.0), (-8.0, 2.5), (-1.0, 2.5)]); // left wing
            m(&[(1.0, -1.0), (8.0, 2.5), (1.0, 2.5)]); // right wing
            m(&[(-0.9, 4.0), (-3.5, 7.0), (-0.9, 6.5)]); // left tailplane
            m(&[(0.9, 4.0), (3.5, 7.0), (0.9, 6.5)]); // right tailplane
        }
        "Character" => {
            dot((0.0, -4.0), 2.3); // head
            m(&[(-2.6, 5.0), (-1.6, -0.5), (1.6, -0.5), (2.6, 5.0)]); // body
            bar((-3.2, 1.0), (3.2, 1.0), 1.4); // arms
        }
        "Building" => {
            m(&[(-6.0, 6.0), (-6.0, -1.5), (0.0, -6.0), (6.0, -1.5), (6.0, 6.0)]);
        }
        "Weapon" => {
            m(&[(-7.0, -2.0), (5.0, -2.0), (5.0, 0.5), (-7.0, 0.5)]); // barrel/slide
            m(&[(-4.0, 0.5), (-1.0, 0.5), (-1.0, 3.5), (-4.0, 3.5)]); // grip
        }
        "World state" => {
            dot((0.0, 0.0), 5.0);
        }
        _ => {
            // prop / other / unnamed: a small filled diamond
            m(&[(0.0, -4.0), (4.0, 0.0), (0.0, 4.0), (-4.0, 0.0)]);
        }
    }
}

/// Draw a row's category icon — a crisp painted vector glyph.
fn row_icon(ui: &mut egui::Ui, cat: &str, sz: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(sz, sz), egui::Sense::hover());
    paint_category_icon(ui.painter(), cat, rect, crate::gui::theme::DIM);
}

/// Integer with thousands separators (e.g. 3007 → "3,007").
pub(crate) fn commafy(n: usize) -> String {
    let s = n.to_string();
    let len = s.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn dir_from(yaw: f32, pitch: f32) -> Vec3 {
    Vec3::new(pitch.cos() * yaw.sin(), pitch.sin(), pitch.cos() * yaw.cos()).normalize()
}

fn name_or_hash(index: &AssetIndex, h: u32) -> String {
    index.names.get(&h).cloned().unwrap_or_else(|| format!("0x{h:08X}"))
}

/// Format an animation-table value: the tables' none-sentinel prints as "—", small integers
/// (flag/enum columns like Looping/Driven) print as numbers, hashes resolve through the name
/// index (game corpora) or fall back to hex.
fn anim_val(index: &AssetIndex, v: u32) -> String {
    if v == mercs2_formats::anim_select::NONE_SENTINEL {
        return "—".into();
    }
    if v < 0x1000 {
        return v.to_string();
    }
    name_or_hash(index, v)
}

/// One ActionTable row's state cells, in column order, with their column names.
fn state_cells(a: &mercs2_formats::anim_select::ActionRow) -> [(&'static str, u32); 8] {
    [
        ("Stance", a.stance),
        ("Action", a.action),
        ("AimState", a.aim_state),
        ("Tandem", a.tandem),
        ("Seat", a.seat),
        ("Target", a.target),
        ("ActionDirection", a.action_direction),
        ("DamageDirection", a.damage_direction),
    ]
}

/// A lookup row's key cells (equipment before Gender), with their column names.
fn lookup_cells(c: &mercs2_formats::anim_select::LookupContext) -> [(&'static str, u32); 5] {
    [
        ("PrimaryEquipmentClass", c.primary_equipment_class),
        ("PrimaryEquipmentName", c.primary_equipment_name),
        ("InUseEquipmentClass", c.in_use_equipment_class),
        ("InUseEquipmentName", c.in_use_equipment_name),
        ("Gender", c.gender),
    ]
}

/// A VehicleAnimationLookup row's key cells, with their column names.
fn vehicle_cells(v: &mercs2_formats::anim_select::VehicleClip) -> [(&'static str, u32); 5] {
    [
        ("VehicleClass", v.vehicle_class),
        ("VehicleName", v.vehicle_name),
        ("SeatName", v.seat_name),
        ("MountedEquipmentClass", v.mounted_equipment_class),
        ("MountedEquipmentName", v.mounted_equipment_name),
    ]
}

/// Every table value a clip is selected by ([`ClipEntry::values`]): each action row's state cells,
/// then the lookup and vehicle key cells, skipping the none-sentinel and values below `0x1000`
/// (flags and enums, which `anim_val` prints as numbers), first occurrence first.
fn clip_cells(
    actions: &[(u32, mercs2_formats::anim_select::ActionRow)],
    contexts: &[mercs2_formats::anim_select::LookupContext],
    vehicles: &[mercs2_formats::anim_select::VehicleClip],
) -> Vec<(&'static str, u32)> {
    const NONE: u32 = mercs2_formats::anim_select::NONE_SENTINEL;
    let mut out: Vec<(&'static str, u32)> = Vec::new();
    let cells = actions
        .iter()
        .flat_map(|(_, a)| state_cells(a))
        .chain(contexts.iter().flat_map(lookup_cells))
        .chain(vehicles.iter().flat_map(vehicle_cells));
    for (col, v) in cells {
        if v != NONE && v >= 0x1000 && !out.iter().any(|(_, x)| *x == v) {
            out.push((col, v));
        }
    }
    out
}

/// The naming field of one value: the typed words, and an Accept for each word order whose hash is
/// the value (`statenamer::matches`).
fn name_field(ui: &mut egui::Ui, draft: &mut String, v: u32, actions: &mut Vec<Act>) {
    ui.add(egui::TextEdit::singleline(draft).id_salt(("name_value", v)).margin(crate::gui::theme::TEXT_EDIT_MARGIN).desired_width(ui.available_width()));
    for m in crate::statenamer::matches(draft, v) {
        ui.horizontal(|ui| {
            if ui.button("Accept").clicked() {
                actions.push(Act::NameValue(v, m.clone()));
            }
            ui.add(egui::Label::new(egui::RichText::new(format!("✓ {m}")).small().color(crate::gui::theme::GOOD)).truncate());
        });
    }
}

/// Deterministic procedural clip name from the animation tables, for clips whose hash has no
/// corpus name. Every component is a game-table value resolved through the name index:
/// the FIRST ActionTable row's non-sentinel state fields (column order) joined with '.',
/// "+N" when more state rows share the clip, then the distinct loadout keys (row order,
/// equipment before Gender) and vehicle keys (class, name, seat, mounted equipment) in
/// parentheses. Same table rows → same name.
fn procedural_clip_name(
    index: &AssetIndex,
    actions: &[(u32, mercs2_formats::anim_select::ActionRow)],
    contexts: &[mercs2_formats::anim_select::LookupContext],
    vehicles: &[mercs2_formats::anim_select::VehicleClip],
) -> Option<String> {
    const NONE: u32 = mercs2_formats::anim_select::NONE_SENTINEL;
    let mut s = String::new();
    if let Some((_, a)) = actions.first() {
        let mut parts: Vec<String> = Vec::new();
        for (_, v) in state_cells(a) {
            if v != NONE {
                parts.push(anim_val(index, v));
            }
        }
        s = parts.join(".");
        if actions.len() > 1 {
            s.push_str(&format!("+{}", actions.len() - 1));
        }
    }
    let mut keys: Vec<String> = Vec::new();
    let key_cells = contexts.iter().flat_map(lookup_cells).chain(vehicles.iter().flat_map(vehicle_cells));
    for (_, v) in key_cells {
        if v != NONE {
            let n = anim_val(index, v);
            if !keys.contains(&n) {
                keys.push(n);
            }
        }
    }
    if !keys.is_empty() {
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(&format!("({})", keys.join("/")));
    }
    if s.is_empty() { None } else { Some(s) }
}

/// The clips a character plays, as the preview lists them and the export ships them: every clip of
/// the AnimationLookup rows keyed to `character`, then the shared rows' clips for the Handles it has
/// none of (`AnimSelector::shared_clips`), then every VehicleAnimationLookup clip (no CharacterName:
/// every human's in-vehicle states). One entry per clip, first occurrence first; a clip answering
/// several Handles lists them all. Each is named by the corpus, else by the table rows that select
/// it (`procedural_clip_name`). Empty when no row is keyed to `character`.
fn character_catalog(index: &AssetIndex, sel: &AnimSelector, character: u32) -> Vec<ClipEntry> {
    let own = sel.character_clips(character);
    if own.is_empty() {
        return Vec::new();
    }
    let own_handles: HashSet<u32> = own.iter().map(|r| r.handle).collect();
    let mut order: Vec<u32> = Vec::new();
    let mut handles: HashMap<u32, Vec<u32>> = HashMap::new();
    let pairs = own
        .iter()
        .chain(sel.shared_clips(character).iter())
        .map(|r| (r.clip, r.handle))
        .chain(sel.vehicle_clips().iter().map(|v| (v.clip, v.handle)))
        .collect::<Vec<_>>();
    for (clip, handle) in pairs {
        let hs = handles.entry(clip).or_default();
        if hs.is_empty() {
            order.push(clip);
        }
        if !hs.contains(&handle) {
            hs.push(handle);
        }
    }
    let shared = sel.shared_character();
    order
        .into_iter()
        .map(|clip| {
            let hs = &handles[&clip];
            let mut actions = Vec::new();
            let mut contexts = Vec::new();
            let mut vehicles = Vec::new();
            for &h in hs {
                actions.extend(sel.handle_actions(h).into_iter().map(|a| (h, a)));
                // A Handle the character has rows for plays them; one it lacks plays the shared rows.
                let key = if own_handles.contains(&h) { character } else { shared };
                contexts.extend(sel.lookup_context(h, key).into_iter().filter(|c| c.clip == clip));
                vehicles.extend(sel.vehicle_context(h).into_iter().filter(|v| v.clip == clip));
            }
            let name =
                index.names.get(&clip).cloned().or_else(|| procedural_clip_name(index, &actions, &contexts, &vehicles));
            ClipEntry {
                hash: clip,
                handles: hs.clone(),
                label: name.clone().unwrap_or_else(|| format!("0x{clip:08X}")),
                name,
                values: clip_cells(&actions, &contexts, &vehicles),
            }
        })
        .collect()
}

/// Extract + decode a texture (full streamed resolution when available) and bind it as the
/// engine's letterboxed plate; records dims/format into the caption.
fn bind_tex_plate(w: &mut WadStack, scene: &mut Scene, tv: &mut TexView) {
    let h = tv.hashes[tv.idx];
    let got = match tv.src {
        Some(s) => w.texture_from(s, h),
        None => w.texture_best(h),
    };
    match got {
        Ok(td) => {
            tv.info = format!("{}x{}  {:?}  {} mips", td.width, td.height, td.format, td.mip_count);
            scene.set_loading_art(&td);
        }
        Err(e) => tv.info = format!("EXTRACT FAILED: {e}"),
    }
}

/// Everything `load_preview` and the donor-reference loader share: container → indexed geometry →
/// textures → skin (native metres) → clips.
#[derive(Clone)]
pub(crate) struct ModelData {
    pub(crate) verts: Vec<mesh::Vertex>,
    pub(crate) indices: Vec<u32>,
    pub(crate) draws: Vec<DrawGroup>,
    pub(crate) stats: mesh::ModelStats,
    pub(crate) skin: mesh::SkinData,
    pub(crate) textures: TexMap,
    /// SEGM state/LOD tier bits the container carries (F11 cycles them; empty = single-tier /
    /// imported) and the bit this build used.
    pub(crate) tiers: Vec<u8>,
    tier: u8,
    /// The ENGINE's destruction state machine (named states + Enter/Exit command scripts) —
    /// docs/destruction_orchestrator_format.md. None = non-destructible. Together with
    /// `hier_nodes` + `indx` it drives GROUND-TRUTH group visibility (no heuristics): break
    /// pieces hide because the entered state's script says so.
    pub(crate) machine: Option<mercs2_formats::orchestrator::StateMachine>,
    pub(crate) hier_nodes: Vec<mercs2_formats::orchestrator::HierNode>,
    indx: Vec<usize>,
    /// The container's top-level model header (authored AABB, node count, LOD-level count, LOD
    /// distance) — the per-model data the engine's LOD selector reads. `None` for imports. This is
    /// what makes the workshop AWARE of the model instead of assuming one global rule; the authored
    /// AABB frames the camera correctly (break-piece anchors no longer inflate the radius).
    pub(crate) header: Option<mercs2_formats::model_cubeize::ModelHeader>,
}

impl From<crate::import::Imported> for ModelData {
    fn from(i: crate::import::Imported) -> ModelData {
        ModelData {
            verts: i.verts,
            indices: i.indices,
            draws: i.draws,
            stats: i.stats,
            skin: i.skin,
            textures: i.textures,
            tiers: Vec::new(),
            tier: 0x01,
            machine: None,
            hier_nodes: Vec::new(),
            indx: Vec::new(),
            header: None,
        }
    }
}

/// CPU-side geometry for a model, wherever it lives: the in-app import/merge store first, else
/// re-read from the WAD stack. This is what merge and export operate on.
fn source_model_data(
    w: &mut WadStack,
    imported: &HashMap<u32, ModelData>,
    hash: u32,
) -> Result<ModelData, String> {
    if let Some(md) = imported.get(&hash) {
        return Ok(md.clone());
    }
    load_model_data(w, hash)
}

pub(crate) fn load_model_data(w: &mut WadStack, hash: u32) -> Result<ModelData, String> {
    load_model_data_tier(w, hash, 0x01)
}
/// The donor, the source, and the [`LowerOpts`] to lower it with — the export's half of the
/// preview.
///
/// [`LowerOpts`]: mercs2_formats::char_lower::LowerOpts
///
/// Exists so `Act::ExportFaithfulCharacter` can call the SAME
/// `mercs2_formats::char_lower::character_into_donor` the Quartermaster calls, instead of the
/// hand-rolled single-host injection it used to carry. That copy could not export what the
/// Quartermaster ships — the working fixture needs five host groups — so "what you see on the
/// pedestal is exactly what gets written" was true of the conform and false of everything after it.
///
/// The preview path (`faithful_char_skin`) still exists and still runs the same
/// `convention_overrides` + donor-transfer policy; this returns that policy as data rather than as
/// an already-built `CharSkin`, because the lowering wants to run `build_character` itself.
pub(crate) fn faithful_lower_opts(
    wad_paths: &[String],
    thash: u32,
    rt: &crate::retarget::Retarget,
    src_path: &std::path::Path,
) -> Result<
    (
        mercs2_formats::char_skin::CharGlbData,
        Vec<u8>,
        mercs2_formats::char_lower::LowerOpts,
    ),
    String,
> {
    let donor = crate::publish::donor_block(wad_paths, thash)?;
    let skel = mercs2_formats::skeleton::Skeleton::from_block(&donor)?;
    let target = mercs2_formats::char_skin::TargetSkeleton::from_skeleton(&skel);
    let glb = crate::import::load_char_glb(src_path)?;
    let opts = mercs2_formats::char_lower::LowerOpts {
        overrides: rt.convention_overrides(target.bones.len()),
        native_rig: rt.convention == crate::retarget::SourceRig::Pandemic,
        // The Workshop export writes a bare model block, not a WAD, so there is nowhere to put a
        // texture block beside it. Skins are bound by the Quartermaster's `textures:`.
        repoints: Vec::new(),
        part_material_textures: std::collections::HashMap::new(),
        // The Workshop preview/export always uses the faithful multi-group path; single-group is a
        // Quartermaster build choice (`AddOutfit::single_group`) for placement-stable foreign rigs.
        single_host: false,
        atlas_cells: std::collections::HashMap::new(),
    };
    Ok((glb, donor, opts))
}


/// The target character skeleton's HIER bone names, in bone order — the Skeleton workbench feeds
/// these to `retarget::Retarget::build` as the map's right-hand side. Empty when the model has no
/// rig or fails to load.
/// Run the FAITHFUL character skinning (`mercs2_formats::char_skin`) for the Skeleton workbench.
/// The workshop's Retarget bone map (auto-mapped + user-curated in the UI) is the AUTHORITATIVE
/// source→target mapping — it is fed to `char_skin` as full overrides, so what the user sees and
/// edits is exactly what the preview renders and the export writes (preview == export == in-game).
/// Returns the `char_skin` result, the raw source glb data, and the target donor block (for
/// injection / the target rig). `target_index == global HIER index` because both the workshop's
/// `target_bone_info` and `TargetSkeleton::from_skeleton` enumerate the target's HIER in order.
pub(crate) fn faithful_char_skin(
    wad_paths: &[String],
    thash: u32,
    rt: &crate::retarget::Retarget,
    src_path: &std::path::Path,
) -> Result<
    (
        mercs2_formats::char_skin::CharSkin,
        mercs2_formats::char_skin::CharGlbData,
        Vec<u8>,
    ),
    String,
> {
    let donor = crate::publish::donor_block(wad_paths, thash)?;
    let skel = mercs2_formats::skeleton::Skeleton::from_block(&donor)?;
    let target = mercs2_formats::char_skin::TargetSkeleton::from_skeleton(&skel);
    let glb = crate::import::load_char_glb(src_path)?;
    // char_skin::build_character runs Logan's automap on the FULL node graph, FINGER-COLLAPSES in
    // NPC-84 space, then resolves onto the donor's HIER by name — so it stays correct on HERO donors
    // and keeps big finger rigs (50 Cent → mattias) under the palette cap. For non-CoD rigs we let it
    // do that and only layer the user's MANUAL overrides on top. CoD's `j_*` naming it can't read, so
    // there we feed the hand-verified explicit table as full overrides.
    // ValveBiped joins CoD on the full-override path. Its names ARE readable by the generic mapper,
    // but `automap`'s `ladder_assign` spreads a chain across the rungs by INDEX (`k*rungs/n`) with no
    // idea where the joints physically sit. ValveBiped carries FOUR spine rungs (it skips Spine3)
    // against Pandemic's three, so the overflow doubles up the BOTTOM rung and every rung above the
    // waist lands low — Spine1 -5.8%, Spine2 -6.3%, Spine4 -14.0% of body height — compressing the
    // torso into the pelvis. `automap` is parity-locked to Logan's mapper (a ValveBiped fixture pins
    // this exact behaviour), so the ladder is corrected HERE, in the convention's hand-verified table,
    // rather than by forking the shared mapper.
    // Pandemic (NATIVE) joins them, for the strongest reason of the three: there is nothing to
    // retarget. A model authored on the exported base kit is ALREADY on the donor's skeleton, so the
    // explicit table is a pure identity by bone name and feeding it as full overrides is what keeps
    // the authoring round-trip lossless. Left on the automap path the game's own rig was detected as
    // `generic`, collapsed 116 bones onto 28, and came back 1.224 m tall with the skull drawn out
    // into a spike — measured on a re-imported `pmc_hum_mattias` bundle.
    // Lifted to `mercs2_formats::retarget::convention_overrides`, where the Quartermaster can
    // reach it too. It lived here, in a binary crate, which is why the headless build silently
    // used the generic automap while this preview used the hand-verified table — the two paths
    // disagreed on 21 of 45 source joints and nothing said so.
    let overrides = rt.convention_overrides(target.bones.len());
    let mut cs = mercs2_formats::char_skin::build_character(&glb.build_input(&target, None, overrides, false))?;
    // DONOR TRANSFER. build_character carries the SOURCE rig's weights across the bone map, which is
    // fuzzy on the limbs for a mismatched rig (a 119-bone Unreal mannequin onto a 116-bone Pandemic
    // skeleton) and tears the arms. Overwrite them by sampling the RETAIL donor's own weights at each
    // conformed vertex -- the exact step the CLI did and this path used to skip, which is why the
    // workshop preview showed broken arms the shipped asset does not have.
    //
    // NOT for a NATIVE rig. Donor transfer exists to repair weights a fuzzy bone map mangled; on a
    // model authored against the exported base kit there is no fuzzy map and its weights ALREADY ARE
    // the retail ones. Resampling them from the donor would throw away every weight the author
    // deliberately painted on new geometry and silently replace it with whatever the stock body does
    // at that point in space — the one thing an authoring round-trip must never do.
    if rt.convention == crate::retarget::SourceRig::Pandemic {
        eprintln!("faithful_char_skin: native rig — keeping the author's own weights (no donor transfer)");
    } else {
        match mercs2_formats::char_skin::donor_transfer::apply_donor_transfer(
            &mut cs,
            &glb.tris,
            &donor,
            &mercs2_formats::char_skin::donor_transfer::DonorTransferOpts::default(),
        ) {
            Ok(msg) => eprintln!("faithful_char_skin: {msg}"),
            Err(e) => eprintln!("faithful_char_skin: donor transfer skipped ({e}); using conform weights"),
        }
    }
    Ok((cs, glb, donor))
}

/// The target HIER bone names AND their bind-pose positions (translation of `world_bind`), index-
/// aligned. Uses `skin.rig` — the SAME rig `RetargetApply` grafts onto the import — so the retarget's
/// target indices line up with what actually gets rendered. Positions feed the spatial align.
pub(crate) fn target_bone_info(
    w: &mut WadStack,
    hash: u32,
    // The full name map (`crate::index::load_all_names`): the GUI's `AssetIndex::names`, or the
    // headless mode's own load.
    all_names: &std::collections::HashMap<u32, String>,
) -> (Vec<String>, Vec<[f32; 3]>, Vec<i32>) {
    let Ok(md) = load_model_data(w, hash) else { return (Vec::new(), Vec::new(), Vec::new()) };
    let hashes: Vec<u32> = md.skin.rig.iter().map(|b| b.name_hash).collect();
    let names_map = resolve_node_names(&hashes, all_names);
    let names = md
        .skin
        .rig
        .iter()
        .map(|b| names_map.get(&b.name_hash).cloned().unwrap_or_else(|| format!("0x{:08X}", b.name_hash)))
        .collect();
    let pos = md
        .skin
        .rig
        .iter()
        .map(|b| [b.world_bind[3][0], b.world_bind[3][1], b.world_bind[3][2]])
        .collect();
    let parents = md.skin.rig.iter().map(|b| b.parent).collect();
    (names, pos, parents)
}

/// The render state a freshly-placed instance of `hash` should have: LOD rung 0, plus the destruction
/// machine's node-enable table at its DEFAULT state (pristine). Every spawned entity needs one —
/// models are uploaded whole now, so an entity with no state draws its wreck too.
///
/// Imported/synthetic models resolve to no container; their draw groups carry `lod_mask = 0xFF` and
/// `node = -1`, so the empty state draws them in full.
pub(crate) fn default_render_state(w: &mut WadStack, hash: u32) -> mercs2_engine::render_state::RenderState {
    use mercs2_formats::orchestrator as orch;
    let Ok(c) = w.extract_container(hash) else {
        return mercs2_engine::render_state::RenderState::rung0(0);
    };
    let hier = orch::parse_hier(&c);
    let sm = orch::parse_state_machine(&c);
    let chosen: Vec<usize> = sm.iter().flat_map(|sm| sm.nodes.iter().map(orch::default_state_index)).collect();
    // A placed vehicle runs its rotor controllers from its first frame: at rest (no crew aboard), the
    // blades show and the blur discs do not.
    let we = w
        .worldentity()
        .and_then(|c| mercs2_formats::worldentity::WorldEntity::parse(&c))
        .unwrap_or_else(|e| panic!("model 0x{hash:08X}: the world's templates: {e}"));
    let node_hashes: Vec<u32> = hier.iter().map(|n| n.hash).collect();
    let mut rotors: Vec<_> = mercs2_formats::rotor::model_rotors(&we, hash, &node_hashes)
        .unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"))
        .iter()
        .map(mercs2_engine::vehicle::rotor::RotorController::new)
        .collect();
    let (node_enable, _) = node_enable_with_rotors(sm.as_ref(), &hier, &chosen, &mut rotors, 0.0, &Default::default())
        .unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"));
    mercs2_engine::render_state::RenderState { lod: 0, view_state: 0x01, node_enable }
}

/// A character kit's part mixer (`mercs2_formats::mixr`) and the world templates that wear it.
pub(crate) struct KitOutfits {
    pub(crate) mixr: mercs2_formats::mixr::Mixr,
    pub(crate) templates: Vec<mercs2_formats::mixr::KitTemplate>,
}

impl KitOutfits {
    /// A template of this kit by its `Name`: [`Mixr::template_outfits`](mercs2_formats::mixr::Mixr::template_outfits).
    /// An error when no template of the kit has the name, or its profile is not the kit's.
    pub(crate) fn of_template(&self, name: &str) -> Result<(usize, Vec<u32>), String> {
        let t = self
            .templates
            .iter()
            .find(|t| t.name.as_deref() == Some(name))
            .ok_or_else(|| format!("no template of this kit is named {name:?}"))?;
        self.mixr.template_outfits(t)
    }
}

/// The kit data of `hash`, or `None` when its container carries no `MIXR`.
pub(crate) fn kit_outfits(w: &mut WadStack, hash: u32) -> Result<Option<KitOutfits>, String> {
    let templates = load_kit_templates(w)?;
    kit_outfits_with(w, hash, &templates.kits)
}

/// [`kit_outfits`] with the world's templates already read ([`load_kit_templates`]).
pub(crate) fn kit_outfits_with(
    w: &mut WadStack,
    hash: u32,
    templates: &[mercs2_formats::mixr::KitTemplate],
) -> Result<Option<KitOutfits>, String> {
    let c = w.extract_container(hash)?;
    let Some(mixr) = mercs2_formats::mixr::Mixr::find(&c)? else { return Ok(None) };
    let templates = templates.iter().filter(|t| t.model == hash).cloned().collect();
    Ok(Some(KitOutfits { mixr, templates }))
}

/// The open stack's `worldentity` templates that name a model, and among them every one that picks
/// a character-kit outfit: a non-zero `ModelMixerProfile` on a model whose container carries a
/// `MIXR`. A profile on a model with no mixer is passed over at spawn (`0x004D0393`: no mixer
/// object, no outfit) — retail has six, the story characters among them — so those templates are
/// not kit templates.
pub(crate) fn load_kit_templates(w: &mut WadStack) -> Result<KitTemplates, String> {
    let we = mercs2_formats::worldentity::WorldEntity::parse(&w.worldentity()?)?;
    let all = mercs2_formats::mixr::kit_templates(&we)?;
    let mut is_kit: HashMap<u32, bool> = HashMap::new();
    let mut out = Vec::new();
    for t in all.iter().cloned() {
        if t.profile == 0 {
            continue;
        }
        let kit = match is_kit.get(&t.model) {
            Some(&k) => k,
            None => {
                // A model no open wad carries (retail templates name 307 such) has no MIXR.
                let present = w
                    .wads
                    .iter()
                    .any(|x| wad::aset_types(x, t.model).iter().any(|(ty, _, _)| *ty == wad::MODEL_ASET_TYPE_ID));
                let k = present && {
                    let c = w.extract_container(t.model)?;
                    mercs2_formats::mixr::Mixr::find(&c)?.is_some()
                };
                is_kit.insert(t.model, k);
                k
            }
        };
        if kit {
            out.push(t);
        }
    }
    let records = mercs2_engine::worldutil::TemplateRecords::from_worldentity(&we)?;
    let mut archetypes: HashMap<u32, Vec<mercs2_engine::spawn::Archetype>> = HashMap::new();
    for t in &all {
        if let Some(&a) = records.archetypes.get(&t.key) {
            let of_model = archetypes.entry(t.model).or_default();
            if !of_model.contains(&a) {
                of_model.push(a);
            }
        }
    }
    Ok(KitTemplates {
        kits: out,
        all,
        rotors: mercs2_formats::rotor::rotor_records(&we)?,
        helicopters: mercs2_formats::rotor::helicopter_keys(&we),
        archetypes,
        effect_starters: {
            let names: HashMap<u32, String> = records.names.into_iter().collect();
            crate::vfxview::starters(&we, &names)?
        },
    })
}

/// The world's templates that name a model: `all` of them, and the `kits` among them — those
/// that pick an outfit of a character kit — plus every template's `Rotor` records, the keys of
/// the helicopter templates, and each model's `archetypes`: what the templates that name it are by
/// the engine's rule (`mercs2_engine::worldutil::TemplateRecords::archetypes`), props left out.
#[derive(Default)]
pub(crate) struct KitTemplates {
    pub kits: Vec<mercs2_formats::mixr::KitTemplate>,
    pub all: Vec<mercs2_formats::mixr::KitTemplate>,
    pub rotors: Vec<(Vec<u32>, mercs2_formats::rotor::RotorRecord)>,
    pub helicopters: std::collections::BTreeSet<u32>,
    pub archetypes: HashMap<u32, Vec<mercs2_engine::spawn::Archetype>>,
    pub effect_starters: HashMap<u32, Vec<crate::vfxview::StartedBy>>,
}

/// The render state that shows exactly `outfit` of kit `hash` at rung 0: the spawn path's per-part
/// `visible` states (`Mixr::outfit_node_states`) run through the same state machine as
/// [`default_render_state`].
pub(crate) fn outfit_render_state(
    w: &mut WadStack,
    hash: u32,
    mixr: &mercs2_formats::mixr::Mixr,
    outfit: u32,
) -> Result<mercs2_engine::render_state::RenderState, String> {
    use mercs2_formats::orchestrator as orch;
    let c = w.extract_container(hash)?;
    let hier = orch::parse_hier(&c);
    let sm = orch::parse_state_machine(&c).ok_or_else(|| format!("kit 0x{hash:08X} has no state machine"))?;
    let chosen = mixr.outfit_node_states(&sm, &hier, outfit)?;
    Ok(mercs2_engine::render_state::RenderState {
        lod: 0,
        view_state: 0x01,
        node_enable: orch::machine_node_enable(&sm, &hier, &chosen).map_err(|e| format!("kit 0x{hash:08X}: {e}"))?,
    })
}

/// One kit part's name: `full` and `short`, which drops the `_`-ended prefix that every texture
/// name of the kit shares (`civ_hum_casual_head_a` → `casual_head_a` beside `civ_hum_baseballcap`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PartName {
    pub(crate) full: String,
    pub(crate) short: String,
}

/// Each part of a kit named by what it shows: the diffuse textures, in draw order, of the groups
/// whose node the part's `visible` state switches on and the kit's no-part default leaves off.
/// A part that switches on no textured group (retail's geometry-less `0x244DDF2E`) is named by
/// its node.
pub(crate) fn kit_part_names(
    mixr: &mercs2_formats::mixr::Mixr,
    sm: &mercs2_formats::orchestrator::StateMachine,
    hier: &[mercs2_formats::orchestrator::HierNode],
    draws: &[DrawGroup],
    index: &AssetIndex,
) -> Result<Vec<PartName>, String> {
    use mercs2_formats::orchestrator as orch;
    let shown = |outfit: u32| -> Result<mercs2_engine::render_state::RenderState, String> {
        let chosen = mixr.outfit_node_states(sm, hier, outfit)?;
        Ok(mercs2_engine::render_state::RenderState { lod: 0, view_state: 0x01, node_enable: orch::machine_node_enable(sm, hier, &chosen)? })
    };
    let none = shown(0)?;
    let mut textures: Vec<Vec<String>> = Vec::new();
    for p in 0..mixr.parts.len() {
        let on = shown(1 << p)?;
        let mut tex: Vec<String> = Vec::new();
        for d in draws.iter().filter(|d| on.node_visible(d.node) && !none.node_visible(d.node)) {
            if let Some(name) = d.diffuse.map(|h| name_or_hash(index, h)) {
                if !tex.contains(&name) {
                    tex.push(name);
                }
            }
        }
        textures.push(tex);
    }
    // The longest `_`-ended prefix every texture name of the kit shares, when there are two to compare.
    let all: Vec<&String> = textures.iter().flatten().collect();
    let mut cut = 0;
    if let [first, _, ..] = &all[..] {
        for (i, _) in first.match_indices('_') {
            let pre = &first[..=i];
            if !all.iter().all(|t| t.starts_with(pre) && t.len() > pre.len()) {
                break;
            }
            cut = i + 1;
        }
    }
    let mut names: Vec<PartName> = textures
        .iter()
        .zip(&mixr.parts)
        .map(|(tex, &node)| match &tex[..] {
            [] => PartName { full: name_or_hash(index, node), short: name_or_hash(index, node) },
            _ => PartName {
                full: tex.join(" + "),
                short: tex.iter().map(|t| &t[cut..]).collect::<Vec<_>>().join(" + "),
            },
        })
        .collect();
    // Parts that show the same textures (retail kit 0x3C9A5987's parts 5 and 6) are told apart by
    // their part number.
    let shared: Vec<bool> = names.iter().map(|n| names.iter().filter(|m| m.short == n.short).count() > 1).collect();
    for (i, n) in names.iter_mut().enumerate() {
        if shared[i] {
            n.short = format!("{} · part {i}", n.short);
            n.full = format!("{} · part {i}", n.full);
        }
    }
    Ok(names)
}

/// Show outfit `n` of `template` on a kit preview: its per-switch states (`Mixr::outfit_node_states`)
/// re-executed through the preview's state machine into the entity's render state. Returns the
/// status line, or why the outfit cannot be shown.
fn show_outfit(p: &mut Preview, scene: &mut Scene, template: &str, n: usize) -> Result<String, String> {
    let Some((kit, _)) = &p.kit else { return Err(format!("{} is not a character kit", p.label)) };
    let sm = p.machine.as_ref().ok_or_else(|| format!("kit {} has no state machine", p.label))?;
    let (pi, outfits) = kit.of_template(template)?;
    let count = outfits.len();
    let outfit = *outfits.get(n).ok_or_else(|| format!("{template:?} has {count} outfit(s); #{n} does not exist"))?;
    let node_state = kit.mixr.outfit_node_states(sm, &p.hier_nodes, outfit)?;
    let names = p.kit_parts.as_ref().map_err(|e| format!("kit {}: parts unreadable: {e}", p.label))?;
    let parts: Vec<&str> = kit.mixr.parts_of(outfit).into_iter().map(|i| names[i].short.as_str()).collect();
    let parts = parts.join(" · ");
    p.node_state = node_state;
    p.regate(scene)?;
    if let Some((_, shown)) = &mut p.kit {
        *shown = Some((template.to_string(), n));
    }
    Ok(format!("{template} — outfit {} of {count} (profile {pi}): {parts}", n + 1))
}

/// The 3-rung cross-fade `view_state` centred on rung `n`: `1<<(n-1) | 1<<n | 1<<(n+1)`, exactly
/// `FUN_0047724e` (the `n-1` term drops off at rung 0; `n+1` past bit 7 falls out of the byte).
/// The Level draft as the Checks board reads it: none without an item and a Depot workspace.
fn draft_info(draft: &crate::leveldraft::Draft, root: Option<&std::path::Path>) -> Option<Result<crate::leveldraft::Info, String>> {
    match (&draft.item, root) {
        (Some(dir), Some(root)) => Some(crate::leveldraft::info(root, dir)),
        _ => None,
    }
}

fn window_view_state(n: u8) -> u8 {
    let bit = |i: i32| -> u8 { if (0..8).contains(&i) { 1u8 << i } else { 0 } };
    bit(n as i32 - 1) | bit(n as i32) | bit(n as i32 + 1)
}

/// Load a model at a specific SEGM state/LOD tier (`active_bit` of `build_indexed_state`) —
/// F11's rebuild path. Falls back to the container's first tier if the requested bit is absent.
fn load_model_data_tier(w: &mut WadStack, hash: u32, want_bit: u8) -> Result<ModelData, String> {
    // A model is scattered across BLOCKS, not held in one container: the resident block ships the
    // object (HIER, SEGM, MTRL, physics, destruction machine) plus its coarsest meshes, and each
    // finer `_P00N_Q(3-N)` block ships geometry + an INDX that names rows in the RESIDENT block's
    // SEGM. Loading only the resident block is what made every vehicle a low-poly far-LOD proxy —
    // a 371-triangle tank in a `_lod_dm` skin. Bind each rung against the resident block and merge
    // them into one buffer; the draw gate then selects per segment, which is what it is for.
    // `Model` owns the cross-block rules — binding each rung's INDX against the resident SEGM, and
    // clearing the tier bits a finer block re-authors so the rungs refine rather than double-draw.
    // Same assembly the game world loads through; visibility stays a per-frame gate decision.
    let m = w.model(hash)?;
    let container = m.resident.clone();
    let tiers = mesh::state_tiers(&container);
    let (verts, indices, draws, stats) = m.flatten();
    // The engine's own named-state machine + the HIER/INDX it acts on — ground-truth
    // destruction visibility comes from executing its scripts, nothing is classified.
    let machine = mercs2_formats::orchestrator::parse_state_machine(&container);
    let hier_nodes = mercs2_formats::orchestrator::parse_hier(&container);
    let indx = mercs2_formats::orchestrator::parse_indx(&container);
    let header = mercs2_formats::model_cubeize::parse_model_header(&container);
    // Rung 0 — the closest tier, what you see standing next to the thing. It used to be empty for
    // vehicles (their near geometry was in a block we never opened), so a "pick the fullest tier"
    // heuristic stood in for it. With the chain assembled, tier 0 is real geometry and needs no
    // guess.
    let tier = if want_bit != 0x01 && tiers.contains(&want_bit) { want_bit } else { 0x01 };
    // FULL mip chain, all three slots. The resident block ships only a coarse mip tail (a 1024²
    // normal map arrives as 1,360 B = 32×32), so loading the resident texture here was serving the
    // preview a blurred model and writing near-empty PNGs on export. `texture_best` assembles the
    // higher mips from the finer LOD blocks of the texture's own cell subtree and memoizes, so the
    // subtree walk that made this "too slow" is now paid once per texture per session.
    let mut textures: TexMap = HashMap::new();
    for d in &draws {
        for h in [d.diffuse, d.normal, d.specular].into_iter().flatten() {
            if !textures.contains_key(&h) {
                if let Ok(t) = w.texture_best(h) {
                    textures.insert(h, t);
                }
            }
        }
    }
    let mut skin = stats.skin_data();
    // Native metres, entity Transform places it — same convention as the streaming world path.
    skin.center = [0.0, 0.0, 0.0];
    skin.scale = 1.0;
    Ok(ModelData {
        verts,
        indices,
        draws,
        stats,
        skin,
        textures,
        tiers,
        tier,
        machine,
        hier_nodes,
        indx,
        header,
    })
}

/// Parse the resident AnimationLookup once (base resident block 3185, else any resident-named
/// block) — the same discovery order as the game's `resolve_player_idle`. A block that carries the
/// lookup but does not parse is a hard error.
pub(crate) fn load_anim_selector(w: &mut wad::Wad) -> Option<AnimSelector> {
    let parse = |i: usize, dec: &[u8]| {
        AnimSelector::from_resident_block(dec).unwrap_or_else(|e| panic!("block {i}: AnimationLookup: {e}"))
    };
    if let Ok(dec) = wad::decompress_block_index(w, 3185) {
        if let Some(s) = parse(3185, &dec) {
            return Some(s);
        }
    }
    let resident: Vec<usize> = {
        let paths = wad::block_paths(w);
        paths
            .iter()
            .enumerate()
            .filter(|(i, p)| *i != 3185 && p.to_ascii_lowercase().contains("resident"))
            .map(|(i, _)| i)
            .collect()
    };
    for i in resident {
        if let Ok(dec) = wad::decompress_block_index(w, i as u16) {
            if let Some(s) = parse(i, &dec) {
                return Some(s);
            }
        }
    }
    None
}

/// Game-script references for an asset: corpus files containing its NAME (exact substring; when
/// the full name has no hits, the name's last two `_` segments are tried — the needle actually
/// used is returned and displayed with the results).
fn lua_references(
    corpus: &[(String, String, String)],
    label: &str,
) -> (String, Vec<(String, Vec<String>)>) {
    let full = label.to_ascii_lowercase();
    let segs: Vec<&str> = full.split('_').collect();
    let tail =
        if segs.len() >= 2 { segs[segs.len() - 2..].join("_") } else { full.clone() };
    for needle in [full.clone(), tail] {
        if needle.len() < 4 || needle.starts_with("0x") {
            continue;
        }
        let mut hits: Vec<(String, Vec<String>)> = Vec::new();
        for (path, content, lower) in corpus {
            if lower.contains(&needle) {
                let lines: Vec<String> = content
                    .lines()
                    .filter(|l| l.to_ascii_lowercase().contains(&needle))
                    .take(3)
                    .map(|l| l.trim().chars().take(96).collect())
                    .collect();
                hits.push((path.clone(), lines));
                if hits.len() >= 12 {
                    break;
                }
            }
        }
        if !hits.is_empty() {
            return (needle, hits);
        }
    }
    (full, Vec::new())
}

/// CharacterName candidates from a model label: the tail after `hum_` (else the whole label),
/// progressively stripping `_suffix` segments — `pmc_hum_mattias_v3` → `mattias_v3` → `mattias`.
/// Every clip the GAME associates with this asset — the set an export must ship.
///
/// The generic rig-matched loader (`clips_for_model`) is the wrong source here: all humans share the
/// same HIER, so it matches by skeleton coverage and is deliberately capped at `MAX_AUTO_CLIPS` (6)
/// to bound decode cost in the preview. That is a working set, not the character's animation set —
/// Mattias has ~100 clips and Chris ~111, and they are DISJOINT.
///
/// The authoritative source is the AnimationLookup table, keyed by `CharacterName = m2(name)`, which
/// is how the engine itself picks a clip (see the human-animation-selection chain). Fall back to the
/// generic set only for a rig the tables do not name — props, vehicles, unnamed skeletons.
pub(crate) fn clips_for_export(
    w: &mut WadStack,
    label: &str,
    rig: &[BoneRig],
    index: &AssetIndex,
) -> (Vec<ClipAnim>, HashMap<u32, String>) {
    let mut names: HashMap<u32, String> = HashMap::new();
    if rig.is_empty() {
        return (Vec::new(), names);
    }
    let hier: Vec<u32> = rig.iter().map(|b| b.name_hash).collect();

    // Character-specific: walk the label's name candidates (pmc_hum_mattias_v3 -> mattias_v3 ->
    // mattias) until one names rows in the table — the preview's own catalog (`character_catalog`),
    // kept to its locomotion: the clips of the handles the stances' locomotion controllers play
    // (`AnimSelector::locomotion_handles`). Clip names are stripped on disk, so most carry the
    // PROCEDURAL name the preview shows, read straight out of the tables, not invented labels.
    let mut want: Vec<u32> = Vec::new();
    let mut table_character = false;
    if let Some(sel) = w.anim_selector() {
        let locomotion = sel.locomotion_handles();
        for cand in character_candidates(label) {
            let catalog = character_catalog(index, &sel, AnimSelector::character_name(&cand));
            if catalog.is_empty() {
                continue;
            }
            table_character = true;
            for e in catalog.into_iter().filter(|e| e.handles.iter().any(|h| locomotion.contains(h))) {
                want.push(e.hash);
                if let Some(n) = e.name {
                    names.insert(e.hash, n);
                }
            }
            break;
        }
    }
    if !table_character {
        // Not a table-named character: the rig-matched animgroup set is all there is.
        let generic = w.clips_for_model(rig);
        for c in &generic {
            if let Some(n) = index.names.get(&c.name_hash) {
                names.insert(c.name_hash, n.clone());
            }
        }
        return (generic, names);
    }
    // A table row can name a clip this rig cannot bind; `clip_for_rig` still returns it (with zero
    // tracks resolved), and the bundle records it as present-but-unbound rather than shipping a
    // dead T-pose animation.
    (want.iter().filter_map(|&h| w.clip_for_rig(&hier, h)).collect(), names)
}

pub(crate) fn character_candidates(label: &str) -> Vec<String> {
    let tail = label.find("hum_").map(|i| &label[i + 4..]).unwrap_or(label);
    let mut v = vec![tail.to_string()];
    let mut cur = tail.to_string();
    while let Some(i) = cur.rfind('_') {
        cur.truncate(i);
        v.push(cur.clone());
    }
    // Model-name → CharacterName aliases: Jennifer's models are `pmc_hum_jen_*` but her
    // AnimationLookup CharacterName is m2("jennifer").
    if v.iter().any(|c| c == "jen") {
        v.push("jennifer".into());
    }
    v
}

/// Imported preview → `model_inject` input: engine verts back to plain positions/normals/uvs,
/// triangles from the index buffer. Rigid (empty joints/weights = bone-0 bind in the donor) —
/// skinned weight transfer is its own workstream. Donor-frame fit is the source file's job.
fn external_mesh_of(md: &ModelData) -> mercs2_formats::model_inject::ExternalMesh {
    external_mesh_transformed(md, 1.0, [0.0; 3], [0.0; 3])
}

/// Conform rotation from XYZ euler degrees (the panel's rotation fields).
fn conform_quat(r_deg: [f32; 3]) -> Quat {
    Quat::from_euler(
        glam::EulerRot::XYZ,
        r_deg[0].to_radians(),
        r_deg[1].to_radians(),
        r_deg[2].to_radians(),
    )
}

/// Bake the conform panel's interactive transform (uniform scale → rotate → translate) into the
/// mesh handed to the conform injector, so what the user positions against the template IS what
/// ships. Normals are rotated (scale is uniform, translation ignored for normals).
fn external_mesh_transformed(
    md: &ModelData,
    scale: f32,
    t: [f32; 3],
    r_deg: [f32; 3],
) -> mercs2_formats::model_inject::ExternalMesh {
    let q = conform_quat(r_deg);
    let s = if scale.abs() > 1e-6 { scale } else { 1.0 };
    let tv = Vec3::from(t);
    let tp = |p: [f32; 3]| {
        let v = q * (Vec3::from(p) * s) + tv;
        [v.x, v.y, v.z]
    };
    let tn = |n: [f32; 3]| {
        let v = (q * Vec3::from(n)).normalize_or_zero();
        [v.x, v.y, v.z]
    };
    mercs2_formats::model_inject::ExternalMesh {
        positions: md.verts.iter().map(|v| tp(v.pos)).collect(),
        normals: md.verts.iter().map(|v| tn(v.normal)).collect(),
        uvs: md.verts.iter().map(|v| v.uv).collect(),
        tris: md.indices.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
        joints: Vec::new(),
        weights: Vec::new(),
    }
}

/// Axis-aligned bbox (min,max) over a ModelData's vertex positions — the REAL geometry envelope
/// used to seed the conform auto-fit (mirrors `inject_static`'s real-envelope fit, not the padded
/// top-INFO bbox).
fn model_pos_bbox(md: &ModelData) -> ([f32; 3], [f32; 3]) {
    let mut mn = [f32::MAX; 3];
    let mut mx = [f32::MIN; 3];
    for v in &md.verts {
        for k in 0..3 {
            mn[k] = mn[k].min(v.pos[k]);
            mx[k] = mx[k].max(v.pos[k]);
        }
    }
    (mn, mx)
}

/// Seed the conform transform so the import fills the donor's real geometry envelope: uniform
/// scale to the tightest axis, centred in X/Z, bottom-aligned in Y (feet/skids on the ground).
/// Returns (scale, translate) for the panel fields; rotation is left to the user.
fn conform_autofit(donor: &ModelData, import: &ModelData) -> (f32, [f32; 3]) {
    let (tmin, tmax) = model_pos_bbox(donor);
    let (mmin, mmax) = model_pos_bbox(import);
    if tmin[0] > tmax[0] || mmin[0] > mmax[0] {
        return (1.0, [0.0; 3]);
    }
    let mut s = f32::MAX;
    for k in 0..3 {
        let md = mmax[k] - mmin[k];
        if md > 1e-4 {
            s = s.min((tmax[k] - tmin[k]).abs() / md);
        }
    }
    if !s.is_finite() || s <= 0.0 {
        s = 1.0;
    }
    let mcen = [(mmin[0] + mmax[0]) * 0.5, mmin[1], (mmin[2] + mmax[2]) * 0.5];
    let tgt = [(tmin[0] + tmax[0]) * 0.5, tmin[1], (tmin[2] + tmax[2]) * 0.5];
    // translate = target - scale*mcen (so mesh min-Y and X/Z centre land on the envelope).
    let t = [tgt[0] - s * mcen[0], tgt[1] - s * mcen[1], tgt[2] - s * mcen[2]];
    (s, t)
}

/// Start what an effect item's viewport runs in the Depot's world `scope`, setting that world's atlas
/// first when the build draws another (`atlas`: the id and rectangles last set).
fn start_depot_fx(
    scene: &mut Scene,
    scope: mercs2_engine::scene::WorldScope,
    want: &crate::depotfx::Want,
    (atlas, rects): (&mut Option<u64>, &mut HashMap<u32, mercs2_formats::fxdict::FxRect>),
) -> Result<crate::vfxview::VfxView, String> {
    if *atlas != Some(want.atlas.id) {
        scene.fx_set_atlas(scope, &want.atlas.texture, &want.atlas.rects)?;
        *rects = want.atlas.rects.iter().map(|r| (r.key, *r)).collect();
        *atlas = Some(want.atlas.id);
    }
    crate::vfxview::VfxView::open(scope, want.hash, want.label.clone(), (*want.effect).clone(), want.started_by.clone(), rects, scene)
}

/// A texture preview's square still (width, height, RGBA) and the outfit part of its label, or why it
/// could not be drawn.
type ShotDrawn = Result<((u32, u32, Vec<u8>), String), String>;

/// The engine's still render for a texture preview: `want.model` wearing the built texture in place of
/// `want.target` (or the game's own, when `want.yours` is `None`), in the preview's own world, at the
/// state a freshly placed instance draws — a character kit at the first outfit of its templates that
/// shows a part wearing the texture — framed on its bounds from three-quarters above, the square
/// centre of the frame kept. The model drawn last is unloaded first.
fn texture_shot(
    w: &mut WadStack,
    scene: &mut Scene,
    (world, scope): (&mut World, mercs2_engine::scene::WorldScope),
    drawn: &mut Option<(u32, Entity)>,
    want: &crate::depottex::ShotWant,
    names: Option<&mercs2_quartermaster::NameTable>,
) -> crate::depottex::Shot {
    let name = names.and_then(|n| n.reverse(want.model)).map_or_else(|| format!("0x{:08X}", want.model), str::to_string);
    let drew = (|| -> ShotDrawn {
        if let Some((h, e)) = drawn.take() {
            world.despawn(e).ok();
            scene.forget_entity(scope, e);
            scene.unload_model(scope, h);
        }
        let mut md = load_model_data(w, want.model)?;
        if !md.draws.iter().any(|d| d.textures.contains(&want.target)) {
            return Err(format!("{name}: no draw of its finest rung cites texture 0x{:08X}", want.target));
        }
        if let Some(td) = &want.yours {
            md.textures.insert(want.target, (**td).clone());
        }
        let (rs, outfit) = shot_render_state(w, want.model, &md.draws, want.target)?;
        scene.load_model(scope, want.model, &md.verts, &md.indices, &md.draws, &md.textures, &md.skin);
        let mats = scene.model_rest_palette(scope, want.model);
        let e = world.spawn((Transform::from_translation(Vec3::ZERO), ModelRef { model: want.model }, AnimState::default(), SkinPalette { mats }));
        *drawn = Some((want.model, e));
        scene.set_entity_render_state(scope, e, rs);
        let (centre, radius) = scene.model_bounds(scope, want.model).ok_or("internal error: the model uploaded has no bounds")?;
        // Close enough that the bounding sphere's height spans most of the engine's 45° vertical view.
        let dist = radius / 22.5f32.to_radians().tan() * 0.8;
        let eye = centre + Vec3::new(0.7, 0.55, 1.0).normalize() * dist;
        let view = glam::Mat4::look_at_lh(eye, centre, Vec3::Y);
        let frame = scene.render_still(scope, world, view, (dist - radius * 1.5).max(dist * 0.01), dist + radius * 1.5)?;
        Ok((crop_square(&frame), outfit))
    })();
    let texture = if want.yours.is_some() { "the built texture" } else { "the game's texture" };
    match drew {
        Ok((image, outfit)) => crate::depottex::Shot {
            id: want.id.clone(),
            label: format!("{name} wearing {texture}{outfit}, as the engine draws it"),
            image: Ok(image),
        },
        Err(e) => crate::depottex::Shot { id: want.id.clone(), label: String::new(), image: Err(e) },
    }
}

/// The centred square of a frame.
fn crop_square(f: &mercs2_engine::scene::CapturedFrame) -> (u32, u32, Vec<u8>) {
    let side = f.width.min(f.height);
    let (x0, y0) = ((f.width - side) / 2, (f.height - side) / 2);
    let mut out = Vec::with_capacity((side * side * 4) as usize);
    for y in y0..y0 + side {
        let at = ((y * f.width + x0) * 4) as usize;
        out.extend_from_slice(&f.rgba[at..at + (side * 4) as usize]);
    }
    (side, side, out)
}

/// The state a texture preview draws `hash` at: a freshly placed instance's ([`default_render_state`]),
/// or for a character kit the first outfit of its templates under which a draw citing `target` shows
/// ([`outfit_render_state`]), with that outfit named. A kit none of whose outfits shows such a draw is
/// an error.
fn shot_render_state(
    w: &mut WadStack,
    hash: u32,
    draws: &[DrawGroup],
    target: u32,
) -> Result<(mercs2_engine::render_state::RenderState, String), String> {
    let Some(kit) = kit_outfits(w, hash)? else { return Ok((default_render_state(w, hash), String::new())) };
    for t in &kit.templates {
        let (_, outfits) = kit.mixr.template_outfits(t)?;
        for (k, o) in outfits.iter().enumerate() {
            let rs = outfit_render_state(w, hash, &kit.mixr, *o)?;
            if draws.iter().any(|d| rs.node_visible(d.node) && d.textures.contains(&target)) {
                return Ok((rs, format!(", outfit {} of {:?}", k + 1, t.label())));
            }
        }
    }
    Err(format!(
        "0x{hash:08X} is a character kit, and no outfit of its {} template(s) shows a part wearing texture 0x{target:08X}",
        kit.templates.len()
    ))
}

/// GPU-upload a model by hash (used by the Fit bench's donor reference for a model not previewed yet).
/// Give world `scope` what its effects draw from, when it has none: the base archive's `vfx` atlas
/// and the `fxdict`'s rectangles, kept in `rects` and `atlas` for the cards that show them.
fn ensure_fx_atlas(
    scene: &mut Scene,
    scope: mercs2_engine::scene::WorldScope,
    w: &mut WadStack,
    rects: &mut HashMap<u32, mercs2_formats::fxdict::FxRect>,
    atlas: &mut Option<mercs2_formats::texture::TextureData>,
) -> Result<(), String> {
    if scene.fx_has_atlas(scope) {
        return Ok(());
    }
    let base = w.wads.first_mut().ok_or("no archive open")?;
    let (texture, read) = mercs2_engine::game_world::load_fx_atlas(base)?;
    scene.fx_set_atlas(scope, &texture, &read)?;
    *rects = read.into_iter().map(|r| (r.key, r)).collect();
    *atlas = Some(texture);
    Ok(())
}

fn load_gpu_only(w: &mut WadStack, (scene, scope): (&mut Scene, mercs2_engine::scene::WorldScope), hash: u32) -> Result<(), String> {
    let md = load_model_data(w, hash)?;
    scene.load_model(scope, hash, &md.verts, &md.indices, &md.draws, &md.textures, &md.skin);
    Ok(())
}

/// Put `md` on the preview pedestal as `hash`: upload to the GPU, spawn its entity at the
/// origin, tear down the previous preview (keeping its model resident if the donor reference still
/// draws it). Works for WAD models and drag-drop imports alike.
#[allow(clippy::too_many_arguments)]
/// Render a bone hierarchy (names + parent indices, `-1` = root) as a collapsible tree. Returns the
/// index of the bone whose row is hovered this frame (for the viewer highlight), if any. `id` keeps
/// two trees in the same panel from colliding.
fn bone_tree(ui: &mut egui::Ui, names: &[String], parents: &[i32], id: &str) -> Option<usize> {
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); names.len()];
    let mut roots: Vec<usize> = Vec::new();
    for i in 0..names.len() {
        match parents.get(i).copied().unwrap_or(-1) {
            p if p >= 0 && (p as usize) < names.len() => children[p as usize].push(i),
            _ => roots.push(i),
        }
    }
    fn draw(ui: &mut egui::Ui, i: usize, names: &[String], kids: &[Vec<usize>], id: &str, hov: &mut Option<usize>) {
        if kids[i].is_empty() {
            if ui.selectable_label(false, egui::RichText::new(names[i].as_str()).monospace()).hovered() {
                *hov = Some(i);
            }
        } else {
            let r = egui::CollapsingHeader::new(egui::RichText::new(names[i].as_str()).monospace())
                .id_salt((id, i))
                .default_open(true)
                .show(ui, |ui| {
                    for &c in &kids[i] {
                        draw(ui, c, names, kids, id, hov);
                    }
                });
            if r.header_response.hovered() {
                *hov = Some(i);
            }
        }
    }
    let mut hov = None;
    for r in roots {
        draw(ui, r, names, &children, id, &mut hov);
    }
    hov
}

/// Compact clip player for the Skeleton page: transport for the current clip + a click-to-play
/// list. Shares the ClipSel / PlayPause / ClipStop actions with the Inspect workbench, so playback
/// state stays in sync no matter which panel drives it.
fn clip_player_compact(ui: &mut egui::Ui, p: &Preview, actions: &mut Vec<Act>) {
    if p.clip_catalog.is_empty() {
        ui.weak("no clips — Apply retarget onto a target skeleton first");
        return;
    }
    if let Some(ci) = p.cur_clip {
        let hash = p.clip_catalog[ci].hash;
        match p.clip_cache.get(&hash) {
            Some(Some(c)) => {
                let dur = c.clip.duration.max(1e-3);
                ui.horizontal(|ui| {
                    if ui.button(if p.playing { "\u{23F8}" } else { "\u{25B6}" }).clicked() {
                        actions.push(Act::PlayPause);
                    }
                    if ui.button("\u{23F9}").clicked() {
                        actions.push(Act::ClipStop);
                    }
                    ui.monospace(format!("{:>4.1} / {dur:.1}s", p.anim_time));
                });
            }
            Some(None) => {
                ui.colored_label(crate::gui::theme::BAD, "clip not bound to this rig");
            }
            None => {
                ui.weak("loading clip\u{2026}");
            }
        }
    }
    crate::gui::theme::scroll_vertical()
        .max_height(340.0)
        .id_salt("skel_clip_scroll")
        .show(ui, |ui| {
            for i in 0..p.clip_catalog.len() {
                let sel = p.cur_clip == Some(i);
                if ui.selectable_label(sel, p.clip_catalog[i].label.as_str()).clicked() {
                    actions.push(Act::ClipSel(i));
                }
            }
        });
}

/// Import a foreign model file (.obj / .gltf / .glb) onto the preview pedestal. The ONE shared path
/// for both the Import button and drag-drop, so they can never drift. Returns the status line.
#[allow(clippy::too_many_arguments)]
fn import_file(
    path: &std::path::Path,
    w: &mut WadStack,
    scene: &mut Scene,
    world: (&mut World, mercs2_engine::scene::WorldScope),
    imported: &mut HashMap<u32, ModelData>,
    preview: &mut Option<Preview>,
    cam_target: &mut Vec3,
    cam_dist: &mut f32,
    retarget: &mut Option<crate::retarget::Retarget>,
    retarget_target: &Option<(u32, String)>,
    retarget_src_path: &mut Option<std::path::PathBuf>,
    wb: &mut Workbench,
    sel_bone: &mut Option<usize>,
    keep: Option<u32>,
    index: &AssetIndex,
    anim_sel: &Option<AnimSelector>,
    lua_corpus: &[(String, String, String)],
) -> String {
    let im = match crate::import::import_model(path) {
        Ok(im) => im,
        Err(e) => return format!("IMPORT FAILED: {e}"),
    };
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("import").to_string();
    let label = format!("import_{stem}");
    let hash = mercs2_formats::hash::pandemic_hash_m2(&label);
    // A rigged import feeds the Skeleton workbench: detect the source rig and (re)build the bone map.
    let src_joints = im.skin_joints.clone();
    let src_pos = im.skin_joint_pos.clone();
    let src_ibm = im.skin_ibm.clone();
    let src_parents = im.skin_parents.clone();
    let md: ModelData = im.into();
    imported.insert(hash, md.clone());
    scene.unload_model(world.1, hash); // re-import of the same file replaces it
    let p = build_preview(
        w, scene, world, hash, label, md, &*preview, keep, index, anim_sel, lua_corpus,
    );
    *cam_target = p.center;
    *cam_dist = (p.radius * 2.4).clamp(0.5, 15000.0);
    let status = if src_joints.is_empty() {
        *retarget = None;
        *retarget_src_path = None;
        format!(
            "imported {} — {} verts, {} groups, {} textures (F6 place, F10 export)",
            p.label, p.verts, p.draws.len(), p.tex_hashes.len()
        )
    } else {
        let (target_names, target_pos, target_parents) = retarget_target
            .as_ref()
            .map(|(h, _)| target_bone_info(w, *h, &index.names))
            .unwrap_or_default();
        let r = crate::retarget::Retarget::build_full(
            src_joints, src_pos, src_ibm, src_parents, target_names, target_pos, target_parents,
        );
        let s = format!(
            "imported RIGGED {} — {} source bones ({}); Skeleton workbench → pick a target + Apply",
            p.label,
            r.source_bones.len(),
            r.convention.label()
        );
        *retarget = Some(r);
        *retarget_src_path = Some(path.to_path_buf());
        *wb = Workbench::Skeleton;
        s
    };
    *sel_bone = None;
    *preview = Some(p);
    status
}

fn build_preview(
    w: &mut WadStack,
    scene: &mut Scene,
    (world, scope): (&mut World, mercs2_engine::scene::WorldScope),
    hash: u32,
    label: String,
    md: ModelData,
    old: &Option<Preview>,
    keep: Option<u32>,
    index: &AssetIndex,
    anim_sel: &Option<AnimSelector>,
    lua_corpus: &[(String, String, String)],
) -> Preview {

    // Tear down the previous preview AFTER the new load succeeded (a failed load keeps the old one).
    // Its model stays loaded when `keep` (the Fit bench's donor reference) still draws it.
    if let Some(p) = old {
        world.despawn(p.entity).ok();
        scene.forget_entity(p.scope, p.entity);
        if p.hash != hash && keep != Some(p.hash) {
            scene.unload_model(p.scope, p.hash);
        }
    }

    scene.load_model(scope, hash, &md.verts, &md.indices, &md.draws, &md.textures, &md.skin);
    // GROUND-TRUTH visibility, exactly the engine's three-clause draw gate, evaluated per segment
    // against THIS entity's state — not baked into the vertex buffer and not keyed by model hash.
    //  - clause 2: the LOD-rung mask vs `view_state` (the tier the preview starts at).
    //  - clause 3: the node-enable table the destruction machine writes. Keyed by the SEGM record's
    //    node, NOT by `INDX[group]` — they disagree (md500: 5 of 19 groups), and it is precisely that
    //    disagreement that used to leave the wreck on screen next to the intact body.
    let node_state: Vec<usize> = md
        .machine
        .as_ref()
        .map(|sm| sm.nodes.iter().map(mercs2_formats::orchestrator::default_state_index).collect())
        .unwrap_or_default();
    for gi in 0..md.draws.len() {
        // Clear any stale per-model override from a previous preview of this hash; the gate decides.
        scene.set_draw_hidden(scope, hash, gi, false);
    }
    // The rotors, from the templates that name the model; a helicopter's start at rest, as a parked
    // one in the world does (`+0x68` unset: no crew aboard).
    let node_hashes: Vec<u32> = md.hier_nodes.iter().map(|n| n.hash).collect();
    let rotors = mercs2_formats::rotor::model_rotors_in(&index.world_templates, &index.rotor_records, hash, &node_hashes)
        .unwrap_or_else(|e| panic!("{label} (0x{hash:08X}): {e}"))
        .iter()
        .map(|r| {
            let hub = md.hier_nodes.iter().find(|n| n.hash == r.hub).map(|n| n.index).expect("model_rotors_in keeps hubs the model has");
            let mut subtree = vec![hub];
            for n in &md.hier_nodes {
                if n.parent.is_some_and(|q| subtree.contains(&q)) {
                    subtree.push(n.index);
                }
            }
            (mercs2_engine::vehicle::rotor::RotorController::new(r), subtree)
        })
        .collect::<Vec<_>>();
    if !rotors.is_empty() && md.skin.rig.len() != md.hier_nodes.len() {
        panic!("{label} (0x{hash:08X}): a {}-bone rig for {} HIER nodes; rotors spin HIER nodes", md.skin.rig.len(), md.hier_nodes.len());
    }
    let heli = index
        .world_templates
        .iter()
        .any(|t| t.model == hash && index.helicopter_keys.contains(&t.key))
        .then(|| mercs2_engine::vehicle::rotor::HeliRotor::new(false));
    let mut bind: Vec<[[f32; 4]; 4]> =
        if md.skin.bones.is_empty() { vec![IDENTITY] } else { md.skin.bones.clone() };
    // Imported rigged meshes carry a single-entry identity skin, but their per-vertex joints index a
    // full source (or, post-retarget, target) palette. Pad with identity so every referenced joint
    // resolves — an out-of-range read returns a zero matrix on the GPU, which collapses those
    // vertices onto the origin (the "smooshed spike"). At identity the mesh renders at its rest pose.
    // No-op for WAD models, whose palette already covers their joints.
    let max_joint = md.verts.iter().flat_map(|v| v.joints).map(|j| j as usize).max().unwrap_or(0);
    if bind.len() <= max_joint {
        bind.resize(max_joint + 1, IDENTITY);
    }
    let entity = world.spawn((
        Transform::IDENTITY,
        ModelRef { model: hash },
        AnimState::default(),
        SkinPalette { mats: bind.clone() },
    ));

    // Frame the camera from the AUTHORED model AABB (the header the engine's LOD selector reads),
    // not the built-geometry bbox: the latter spans every break-piece anchor (ejected far from the
    // body), which over-inflated the orbit radius (destroyer read ~90 m). Fall back to the built
    // bbox for imports / headerless models.
    let (bmin, bmax) = match &md.header {
        Some(h) => (Vec3::from(h.aabb_min), Vec3::from(h.aabb_max)),
        None => (Vec3::from(md.stats.bbox_min), Vec3::from(md.stats.bbox_max)),
    };
    let center = (bmin + bmax) * 0.5;
    let radius = ((bmax - bmin).length() * 0.5).max(0.5);
    let mut tex_hashes: Vec<u32> = md.textures.keys().copied().collect();
    tex_hashes.sort_unstable();
    let tris = md.indices.len() / 3;
    let (lua_needle, lua_refs) = lua_references(lua_corpus, &label);

    // Clip catalog: prefer the CHARACTER-SPECIFIC AnimationLookup set — every character (merc,
    // NPC, DLC costume) has its own rows keyed by CharacterName = m2(name), so two humans with
    // the same skeleton still get THEIR clips (which the generic rig-coverage loader cannot do —
    // all humans share the HIER, so it returned the same animgroup for everyone).
    let hier: Vec<u32> = md.skin.rig.iter().map(|b| b.name_hash).collect();
    let mut clip_cache: HashMap<u32, Option<ClipAnim>> = HashMap::new();
    let mut clip_catalog: Vec<ClipEntry> = Vec::new();
    let mut character_set = None;
    if let Some(sel) = anim_sel {
        for cand in character_candidates(&label) {
            let catalog = character_catalog(index, sel, AnimSelector::character_name(&cand));
            if !catalog.is_empty() {
                clip_catalog = catalog;
                character_set = Some(cand);
                break;
            }
        }
    }
    if clip_catalog.is_empty() && !hier.is_empty() {
        // Generic fallback (props/vehicles/unnamed rigs): rig-matched animgroup clips, already
        // decoded — seed the cache directly.
        for ca in w.clips_for_model(&md.skin.rig) {
            let name = index.names.get(&ca.name_hash).cloned();
            clip_catalog.push(ClipEntry {
                hash: ca.name_hash,
                handles: Vec::new(),
                label: name.clone().unwrap_or_else(|| format!("0x{:08X}", ca.name_hash)),
                name,
                values: Vec::new(),
            });
            clip_cache.insert(ca.name_hash, Some(ca));
        }
    }

    // A character kit (its container carries a MIXR) shows nothing until an outfit is chosen; a row
    // labelled by one of its templates opens on that template's first outfit.
    let kit = match kit_outfits_with(w, hash, &index.kit_templates) {
        Ok(k) => k.map(|k| (k, None)),
        Err(e) => {
            eprintln!("[workshop] ERROR: kit data of {label} (0x{hash:08X}) unreadable: {e}");
            None
        }
    };
    let opens_outfit = kit
        .as_ref()
        .is_some_and(|(k, _)| k.templates.iter().any(|t| t.name.as_deref() == Some(label.as_str())));
    let kit_parts = match (&kit, &md.machine) {
        (Some((k, _)), Some(sm)) => kit_part_names(&k.mixr, sm, &md.hier_nodes, &md.draws, index),
        (Some(_), None) => Err("the kit has no state machine".to_string()),
        (None, _) => Ok(Vec::new()),
    };

    let mut p = Preview {
        hash,
        label,
        entity,
        scope,
        rig: md.skin.rig.clone(),
        bind,
        draws: md.draws,
        tex_hashes,
        clip_catalog,
        character_set,
        clip_cache,
        hier,
        retarget_source: None,
        tiers: md.tiers.clone(),
        tier: md.tier,
        machine: md.machine.clone(),
        hier_nodes: md.hier_nodes.clone(),
        indx: md.indx.clone(),
        node_state,
        kit,
        kit_parts,
        health: 1.0,
        hide_ruin: false,
        node_enable: Vec::new(),
        rotors,
        heli,
        rotor_input: 0.0,
        header: md.header,
        lua_needle,
        lua_refs,
        cur_clip: None,
        anim_time: 0.0,
        playing: false,
        sel_group: 0,
        hidden: HashSet::new(),
        verts: md.verts.len(),
        tris,
        center,
        radius,
    };
    p.regate(scene).unwrap_or_else(|e| panic!("{}: {e}", p.label));
    if opens_outfit {
        let template = p.label.clone();
        if let Err(e) = show_outfit(&mut p, scene, &template, 0) {
            eprintln!("[workshop] ERROR: outfit 1 of {template:?}: {e}");
        }
    }
    p
}

/// The folder [`ExportDialog`] proposes, and the one the headless exports write under.
pub(crate) const EXPORT_ROOT: &str = "workshop_export";

/// What the Export dialog writes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ExportFormat {
    /// [`export_bundle_by_hash`]: glTF with the rig and every clip, each LOD rung's original
    /// container bytes, the textures, and the manifest that reassembles them.
    Bundle,
    /// [`export_model_data`]: an OBJ per LOD rung with MTL materials and decoded PNG textures.
    Obj,
}

impl ExportFormat {
    const ALL: [ExportFormat; 2] = [ExportFormat::Bundle, ExportFormat::Obj];
    fn label(self) -> &'static str {
        match self {
            ExportFormat::Bundle => "Lossless bundle",
            ExportFormat::Obj => "OBJ + MTL + PNG",
        }
    }
    fn what(self) -> &'static str {
        match self {
            ExportFormat::Bundle => {
                "glTF with the rig and every clip, each LOD rung's original bytes, textures, and a manifest to rebuild it"
            }
            ExportFormat::Obj => "a static mesh per LOD rung, materials, and decoded textures",
        }
    }
}

/// The Export dialog: what is being exported, and the name, format and folder chosen for it.
struct ExportDialog {
    hash: u32,
    label: String,
    name: String,
    format: ExportFormat,
    folder: PathBuf,
    /// The kit outfit to write, for a kit-template row shown in the viewport.
    outfit: Option<usize>,
    /// A drag-dropped import: it has no LOD-rung container, so only OBJ applies.
    imported: bool,
}

impl ExportDialog {
    fn new(hash: u32, label: &str, outfit: Option<usize>, imported: bool) -> ExportDialog {
        ExportDialog {
            hash,
            label: label.to_string(),
            name: label.to_string(),
            format: if imported { ExportFormat::Obj } else { ExportFormat::Bundle },
            folder: PathBuf::from(EXPORT_ROOT),
            outfit,
            imported,
        }
    }

    /// Why `format` cannot be written for this asset, if it cannot.
    fn refusal(&self, format: ExportFormat) -> Option<&'static str> {
        (self.imported && format == ExportFormat::Bundle)
            .then_some("an imported mesh has no LOD-rung container to bundle")
    }
}

/// `name` as a folder name: anything but ASCII letters, digits, `_` and `-` becomes `_`.
pub(crate) fn export_dir_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

/// Headless OBJ export (`--export <name|0xHASH>`): resolve the model through a fresh stack and
/// write it out as OBJ + textures under [`EXPORT_ROOT`]. The rigged sibling is `--export-bundle`.
pub(crate) fn export_by_hash(
    base: &str,
    overlays: &[String],
    hash: u32,
    label: &str,
) -> Result<String, String> {
    let mut w = WadStack::open(base, overlays)?;
    let md = load_model_data(&mut w, hash)?;
    export_model_data(&md, std::path::Path::new(EXPORT_ROOT), label)
}

/// LOSSLESS bundle export: editable glTF (+PNG skins) alongside the ORIGINAL container bytes of
/// every LOD rung, plus the manifest that maps one onto the other. See `bundle.rs` — the point is
/// that chunks we have not reversed (PHY2/CHDR/CEXE/SWIT/...) survive byte-exact, so the asset can
/// always be rebuilt even where our understanding is incomplete.
pub(crate) fn export_bundle_by_hash(
    base: &str,
    overlays: &[String],
    hash: u32,
    label: &str,
    // The folder name under `outroot` (made safe by `export_dir_name`).
    name: &str,
    // The name catalog — also the source of each clip's procedural (ActionTable-derived) name.
    index: &AssetIndex,
    outroot: &std::path::Path,
    // For a kit template's row (`label` names a template of this kit): which of its outfits to write
    // (0-based; the first when `None`). Ignored for any other model.
    outfit: Option<usize>,
) -> Result<String, String> {
    let mut w = WadStack::open(base, overlays)?;
    let md = load_model_data(&mut w, hash)?;
    // A kit template's bundle is the template's outfit, every LOD tier of it — the groups whose node
    // the outfit's state machine leaves enabled — not the whole kit with every head on.
    let mut suffix = String::new();
    let draws: Vec<DrawGroup> =
        if index.kit_templates.iter().any(|t| t.model == hash && t.name.as_deref() == Some(label)) {
            let kit = kit_outfits_with(&mut w, hash, &index.kit_templates)?
                .ok_or_else(|| format!("{label}: its model 0x{hash:08X} carries no MIXR"))?;
            let (_, outfits) = kit.of_template(label)?;
            let n = outfit.unwrap_or(0);
            let o = *outfits
                .get(n)
                .ok_or_else(|| format!("{label:?} has {} outfit(s); #{n} does not exist", outfits.len()))?;
            let rs = outfit_render_state(&mut w, hash, &kit.mixr, o)?;
            suffix = format!("_outfit{}", n + 1);
            md.draws.iter().filter(|d| rs.node_visible(d.node)).cloned().collect()
        } else {
            md.draws.clone()
        };
    // The LOD chain, raw. Resolution walks the whole open stack (base + patch overlays).
    let mut lods: Vec<mercs2_engine::wad::ModelLod> = Vec::new();
    for wad in w.wads.iter_mut().rev() {
        if let Ok(l) = mercs2_engine::wad::extract_model_lods(wad, hash) {
            lods = l;
            break;
        }
    }
    if lods.is_empty() {
        return Err(format!("no model container for 0x{hash:08X}"));
    }
    // The character's FULL animation set from the AnimationLookup tables (~100 for Mattias), not the
    // 6-clip working set the preview's generic loader is capped at.
    let (clips, clip_names) = clips_for_export(&mut w, label, &md.skin.rig, index);
    let dir = outroot.join(format!("{}{suffix}", export_dir_name(name)));
    crate::bundle::export_bundle(
        &dir,
        label,
        hash,
        &lods,
        &md.verts,
        &md.indices,
        &draws,
        &md.textures,
        &md.hier_nodes,
        md.header.as_ref(),
        &md.skin.rig,
        &clips,
        &clip_names,
        &index.names,
    )?;
    Ok(dir.to_string_lossy().into_owned())
}

/// Handle to an in-flight background bundle export (poll `rx` once per frame). Mirrors
/// [`crate::publish::Publisher`].
pub(crate) struct Exporter {
    pub rx: std::sync::mpsc::Receiver<Result<String, String>>,
    /// The asset being exported — for the progress window and the completion message.
    pub label: String,
}

/// Run a WAD-asset bundle export off the UI thread. The bundle path opens its OWN wad stack and
/// touches neither the app's live stack nor the GPU, so it is safe to hand to a worker — and it
/// MUST be, because decoding a character's full clip set (~100 for Mattias/Jen) takes seconds and
/// blocked the event loop, painting the window "Not Responding" until it finished.
pub(crate) fn export_bundle_in_background(
    base: String,
    overlays: Vec<String>,
    hash: u32,
    label: String,
    name: String,
    index: AssetIndex,
    outroot: std::path::PathBuf,
    outfit: Option<usize>,
) -> Exporter {
    let (tx, rx) = std::sync::mpsc::channel();
    let worker_label = label.clone();
    std::thread::spawn(move || {
        let _ = tx.send(export_bundle_by_hash(&base, &overlays, hash, &worker_label, &name, &index, &outroot, outfit));
    });
    Exporter { rx, label }
}

/// Write a model to `<outroot>/<name>/` as OBJ + MTL + decoded PNG textures (game-space
/// coordinates, one `usemtl` per draw group). Works for WAD assets and imports —
/// the hand-off point into the UCFX/patch pipeline.
fn export_model_data(md: &ModelData, outroot: &std::path::Path, name: &str) -> Result<String, String> {
    let dir = outroot.join(export_dir_name(name));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    // Textures → PNG (decoded from BC), MTL materials per draw group. Every slot the material binds
    // is written, not just the diffuse: the normal (`_nm`) and specular (`_sm`) maps are half the
    // look of these assets and a modder can't re-author what the export never handed them.
    let mut mtl = String::new();
    let mut written: HashMap<u32, String> = HashMap::new();
    let mut emit = |h: u32, dir: &std::path::Path| -> Result<Option<String>, String> {
        if let Some(n) = written.get(&h) {
            return Ok(Some(n.clone()));
        }
        let Some(td) = md.textures.get(&h) else { return Ok(None) };
        let name = format!("tex_0x{h:08X}.png");
        // Decoded dims, NOT the declared ones — a texture whose higher mips never streamed covers
        // only a smaller surface, and writing it at the declared size yields a mostly-empty plate.
        let (w, h_px, rgba) = crate::texpng::decode_bc(td);
        crate::texpng::write_png(dir.join(&name).to_str().unwrap_or(&name), w, h_px, &rgba)?;
        written.insert(h, name.clone());
        Ok(Some(name))
    };
    for (gi, d) in md.draws.iter().enumerate() {
        mtl.push_str(&format!("newmtl m{gi}\nKd 1 1 1\n"));
        for (key, slot) in [("map_Kd", d.diffuse), ("map_Bump", d.normal), ("map_Ks", d.specular)] {
            if let Some(h) = slot {
                if let Some(name) = emit(h, &dir)? {
                    mtl.push_str(&format!("{key} {name}\n"));
                }
            }
        }
        mtl.push('\n');
    }
    std::fs::write(dir.join("model.mtl"), mtl).map_err(|e| e.to_string())?;

    // OBJ: shared vertex block, faces per group (1-based indices, game space verbatim).
    let mut obj = String::with_capacity(md.verts.len() * 48);
    obj.push_str("mtllib model.mtl\n");
    for v in &md.verts {
        obj.push_str(&format!("v {} {} {}\n", v.pos[0], v.pos[1], v.pos[2]));
    }
    for v in &md.verts {
        obj.push_str(&format!("vt {} {}\n", v.uv[0], 1.0 - v.uv[1]));
    }
    for v in &md.verts {
        obj.push_str(&format!("vn {} {} {}\n", v.normal[0], v.normal[1], v.normal[2]));
    }
    // One OBJ object per LOD rung. The rungs REFINE each other — the same HIER node is re-authored
    // at each detail level, so the resident block's 736-triangle van body and P001's 9,360-triangle
    // version occupy the same space. Emitting them flat stacked every detail level on top of the
    // others. Nothing is dropped: each rung becomes its own `o LOD<n>` object (0 = resident/coarsest)
    // that a modeller can isolate, hide, or edit independently.
    let mut rungs: Vec<u8> = md.draws.iter().map(|d| d.rung).collect();
    rungs.sort_unstable();
    rungs.dedup();
    for rung in rungs {
        obj.push_str(&format!("o LOD{rung}\n"));
        for (gi, d) in md.draws.iter().enumerate().filter(|(_, d)| d.rung == rung) {
            obj.push_str(&format!("g LOD{rung}_group{gi}_seg{}_node{}\nusemtl m{gi}\n", d.seg_id, d.node));
            let s = d.index_start as usize;
            let e = ((d.index_start + d.index_count) as usize).min(md.indices.len());
            for tri in md.indices[s..e].chunks_exact(3) {
                let (a, b, c) = (tri[0] + 1, tri[1] + 1, tri[2] + 1);
                obj.push_str(&format!("f {a}/{a}/{a} {b}/{b}/{b} {c}/{c}/{c}\n"));
            }
        }
    }
    std::fs::write(dir.join("model.obj"), obj).map_err(|e| e.to_string())?;
    Ok(dir.to_string_lossy().into_owned())
}

/// Render the hero portrait for the Saves page at the given [`crate::shot::OrbitCam`] and return
/// an updated `egui::TextureHandle`.
///
/// Pipeline:
/// 1. Look up (or lazily build) a per-hash [`crate::shot::HeroRenderer`] in `renderers`. The
///    first miss pays the ~500 ms model-load + pipeline + mesh-upload cost; subsequent calls
///    for the same hash reuse the stashed renderer.
/// 2. Call `render_rgba(cam, size)` to get back one RGBA8 frame at the viewport's pixel size —
///    the renderer rewrites the camera uniform (and rebuilds its targets only when `size`
///    changed), so this part is on the order of a draw + readback.
/// 3. Build an `egui::ColorImage` from the bytes. If `existing_tex` is `Some`, mutate it in
///    place via `TextureHandle::set` so egui reuses the GPU allocation (and the Image widget
///    binding doesn't flicker on drag); otherwise allocate a new handle via `ctx.load_texture`.
///
/// Draw ranges carry their decoded diffuse/normal/specular — `md.textures` already holds the
/// FULL mip chain (`WadStack::texture_best` assembled it), and `texpng::decode_bc` resolves
/// DXT1/DXT5 into RGBA8. A `None` slot (unassigned material texture) falls back to the shot
/// shader's flat sampler.
fn ensure_hero_render(
    w: &mut WadStack,
    samplers: &mercs2_formats::shader_registrations::PixelSamplers,
    hash: u32,
    name: &str,
    cam: &crate::shot::OrbitCam,
    size: (u32, u32),
    renderers: &mut HashMap<u32, crate::shot::HeroRenderer>,
    existing_tex: Option<egui::TextureHandle>,
    ctx: &egui::Context,
) -> Result<egui::TextureHandle, String> {
    if size.0 == 0 || size.1 == 0 {
        return Err(format!("hero viewport size not reported before render ({}x{})", size.0, size.1));
    }
    // Build-or-fetch the per-hash renderer.
    if !renderers.contains_key(&hash) {
        let md = crate::app::load_model_data(w, hash)
            .map_err(|e| format!("load `{name}` (0x{hash:08X}): {e}"))?;
        if md.verts.is_empty() || md.indices.is_empty() || md.draws.is_empty() {
            return Err(format!(
                "model `{name}` loaded with no geometry (verts={}, indices={}, draws={})",
                md.verts.len(),
                md.indices.len(),
                md.draws.len()
            ));
        }
        // SV from the model's own BLENDINDICES/BLENDWEIGHT, posed by the model's REST palette
        // (`SkinData::bones`, the reference pose retail holds for undriven nodes) — what a portrait
        // wants; pose/animation is a non-goal for this round.
        let sv: Vec<crate::shot::SV> = md
            .verts
            .iter()
            .map(|v| crate::shot::SV {
                pos: v.pos,
                _p0: 0.0,
                normal: v.normal,
                _p1: 0.0,
                uv: v.uv,
                _p2: [0.0, 0.0],
                tangent: v.tangent,
                joints: [
                    v.joints[0] as u32,
                    v.joints[1] as u32,
                    v.joints[2] as u32,
                    v.joints[3] as u32,
                ],
                weights: [
                    v.weights[0] as f32 / 255.0,
                    v.weights[1] as f32 / 255.0,
                    v.weights[2] as f32 / 255.0,
                    v.weights[3] as f32 / 255.0,
                ],
                color: v.color,
            })
            .collect();
        const IDENT: [[f32; 4]; 4] = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let palette: Vec<[[f32; 4]; 4]> = if md.skin.bones.is_empty() { vec![IDENT] } else { md.skin.bones.clone() };
        let draws: Vec<crate::shot::DrawTex> = md
            .draws
            .iter()
            .filter(|d| d.index_count > 0)
            .map(|d| {
                let s = mercs2_engine::render::material_slots(d, samplers)
                    .map_err(|e| format!("model `{name}` (0x{hash:08X}): {e}"))?;
                Ok(crate::shot::DrawTex {
                    index_start: d.index_start,
                    index_count: d.index_count,
                    diffuse: s.diffuse.and_then(|h| md.textures.get(&h)).map(crate::texpng::decode_bc),
                    normal: s.normal.and_then(|h| md.textures.get(&h)).map(crate::texpng::decode_bc),
                    slot1: s.slot1.and_then(|h| md.textures.get(&h)).map(crate::texpng::decode_bc),
                    slot1_role: s.slot1_role,
                    material_flags: d.material_flags,
                    material_data: d.material_data,
                    output_alpha: s.output_alpha,
                })
            })
            .collect::<Result<_, String>>()?;
        if draws.is_empty() {
            return Err(format!(
                "model `{name}` has {} draws but every one is empty — nothing to render",
                md.draws.len()
            ));
        }
        let r = crate::shot::HeroRenderer::new(
            &sv,
            &md.indices,
            &palette,
            (md.stats.bbox_min, md.stats.bbox_max),
            &draws,
        );
        renderers.insert(hash, r);
    }

    // Draw at the requested camera.
    let renderer = renderers.get_mut(&hash).expect("just inserted");
    let rgba = renderer.render_rgba(cam, size);
    let img = egui::ColorImage::from_rgba_unmultiplied([size.0 as usize, size.1 as usize], &rgba);
    // Reuse the existing texture handle on a redraw so the Image widget stays bound to the same
    // id — otherwise a drag-orbit frame-swap can briefly show the old texture at the new rect
    // size while egui catches up to the new allocation.
    if let Some(mut tex) = existing_tex {
        tex.set(img, egui::TextureOptions::LINEAR);
        Ok(tex)
    } else {
        Ok(ctx.load_texture(format!("hero_{hash:08X}"), img, egui::TextureOptions::LINEAR))
    }
}

#[cfg(test)]
mod rail_tests {
    use super::{bench_page, filter_rows, in_lens, Kind, Workbench};
    use crate::domain::Domain;
    use crate::index::AssetRow;

    /// Every page, through a match the compiler checks: a variant added to `Workbench` does not
    /// build here until it is listed, so it cannot dodge the reachability test.
    fn every_page() -> Vec<Workbench> {
        fn listed(w: Workbench) {
            match w {
                Workbench::Inspect
                | Workbench::Level
                | Workbench::Saves
                | Workbench::Mods
                | Workbench::Skeleton
                | Workbench::Depot
                | Workbench::Quartermaster
                | Workbench::Settings
                | Workbench::Live
                | Workbench::Domain(_) => {}
            }
        }
        let mut pages = vec![
            Workbench::Inspect,
            Workbench::Level,
            Workbench::Saves,
            Workbench::Mods,
            Workbench::Skeleton,
            Workbench::Depot,
            Workbench::Quartermaster,
            Workbench::Settings,
            Workbench::Live,
        ];
        pages.extend(Domain::ALL.into_iter().map(Workbench::Domain));
        pages.iter().for_each(|w| listed(*w));
        pages
    }

    /// Layers are the Level page's: Inspect lists every other kind.
    #[test]
    fn inspects_tabs_are_every_kind_but_layers() {
        let rest: Vec<&str> = Kind::ALL.into_iter().filter(|k| *k != Kind::Layer).map(Kind::label).collect();
        assert_eq!(Kind::TABS.map(Kind::label).to_vec(), rest);
    }

    /// The rail lists the mockup's entries in `RailLevel`'s order; Live and Log sit at its foot.
    #[test]
    fn the_rail_is_in_the_mockups_order() {
        let labels: Vec<&str> = Workbench::ALL.iter().map(|w| w.label()).collect();
        assert_eq!(labels, ["Inspect", "Level", "Saves", "Driving", "Missions", "Systems", "Depot", "Shipment", "Settings"]);
        assert!(!Workbench::ALL.contains(&Workbench::Live), "Live is pinned to the foot, not listed");
    }

    /// Inspect's Lens row offers the model domains that are not rail pages, in the mockup's order.
    #[test]
    fn inspect_offers_the_mockups_lenses() {
        let labels: Vec<&str> = Workbench::lenses().iter().map(|d| d.label()).collect();
        assert_eq!(labels, ["World", "Characters", "Weapons"]);
    }

    /// Every page is reached from somewhere: the rail, the rail's foot (Live), or a bench opened
    /// on a contribution. A domain that is not a page is a Lens.
    #[test]
    fn every_page_is_reachable() {
        let mut reached: Vec<Workbench> = Workbench::ALL.to_vec();
        reached.push(Workbench::Live);
        reached.push(bench_page(crate::quartermaster::Craft::Rig));
        reached.push(bench_page(crate::quartermaster::Craft::Conform));
        for page in every_page() {
            match page {
                Workbench::Domain(d) if !reached.contains(&page) => {
                    assert!(Workbench::lenses().contains(&d), "{} is neither a page nor a Lens", d.label());
                }
                _ => assert!(reached.contains(&page), "{} is not reachable", page.label()),
            }
        }
    }

    /// A bench works on a Shipment contribution, so it lights Shipment; every rail page lights itself.
    #[test]
    fn a_bench_lights_shipment() {
        for b in [crate::quartermaster::Craft::Rig, crate::quartermaster::Craft::Conform] {
            assert!(bench_page(b) == Workbench::Mods || bench_page(b) == Workbench::Skeleton);
            assert!(bench_page(b).rail_entry() == Workbench::Quartermaster);
        }
        for w in Workbench::ALL {
            assert!(w.rail_entry() == w, "{} does not light itself", w.label());
        }
    }

    fn row(name: &str) -> AssetRow {
        AssetRow { hash: 0, type_id: 0, block: 0, src: 0, others: Vec::new(), name: Some(name.to_string()), template: None, faction: None, started_by: None, archetypes: Vec::new() }
    }

    /// A Lens pill's count is the number of rows the list shows under it, and the Lenses never
    /// claim a row twice.
    #[test]
    fn a_lens_count_is_what_the_lens_lists() {
        let rows = [
            row("al_veh_helicopter_havoc"),
            row("pmc_hum_mattias"),
            row("al_bld_hq_01"),
            row("us_wpn_rifle_m4"),
        ];
        let mut lensed = 0;
        for lens in std::iter::once(None).chain(Workbench::lenses().into_iter().map(Some)) {
            let n = rows.iter().filter(|r| in_lens(lens, r)).count();
            assert_eq!(n, filter_rows(&rows, Kind::Model, "", lens, &std::collections::HashMap::new()).len());
            if lens.is_some() {
                assert_eq!(n, 1, "{:?} should hold exactly one of the four", lens.map(|d| d.label()));
                lensed += n;
            } else {
                assert_eq!(n, rows.len());
            }
        }
        // The helicopter is Driving's: a rail page, not a Lens.
        assert_eq!(lensed, 3);
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use crate::chains::{resolve, Chain, Step};
    use std::path::Path;

    /// A one-step chain: `set` usable when `ok`, broken otherwise; nothing set when `None`.
    fn chain(set: Option<&str>, ok: bool) -> Chain {
        resolve(vec![Step::Set { label: "saved setting".into(), set: set.map(PathBuf::from) }], |p| {
            if ok {
                Ok(p.to_path_buf())
            } else {
                Err(("FILE MISSING", format!("{} is gone", p.display())))
            }
        })
    }

    #[test]
    fn startup_opens_settings_on_the_first_chain_with_no_answer() {
        assert_eq!(next_step(None, None, &chain(None, false), &chain(Some("/d"), true)), Next::Setup(SettingsSection::Game));
        assert_eq!(next_step(None, None, &chain(Some("/g"), true), &chain(Some("/d"), false)), Next::Setup(SettingsSection::Data));
        assert_eq!(
            next_step(None, None, &chain(Some("/g"), true), &chain(Some("/d"), true)),
            Next::Boot { archive: Some(PathBuf::from("/g")), data: true }
        );
        // No reference data set or found: the boot downloads it.
        assert_eq!(
            next_step(None, None, &chain(Some("/g"), true), &chain(None, false)),
            Next::Boot { archive: Some(PathBuf::from("/g")), data: true }
        );
    }

    #[test]
    fn a_changed_source_reloads_what_it_feeds_and_nothing_else() {
        let (g, d) = (Some(Path::new("/g")), Some(Path::new("/d")));
        assert_eq!(next_step(g, d, &chain(Some("/g"), true), &chain(Some("/d"), true)), Next::Stay);
        assert_eq!(
            next_step(g, d, &chain(Some("/g"), true), &chain(Some("/d2"), true)),
            Next::Boot { archive: None, data: true },
            "a new bundle reloads only the bundle"
        );
        assert_eq!(
            next_step(g, d, &chain(Some("/g2"), true), &chain(Some("/d"), true)),
            Next::Boot { archive: Some(PathBuf::from("/g2")), data: true },
            "a new archive reloads the bundle with it"
        );
        assert_eq!(
            next_step(g, d, &chain(Some("/gone"), false), &chain(Some("/d"), true)),
            Next::Setup(SettingsSection::Game),
            "a source broken under a running archive unloads it into Settings"
        );
    }
}

#[cfg(test)]
mod inspect_tests {
    use super::*;
    use crate::domain::Domain;

    /// A row's menu follows what the row is: a font, a UI movie, a FaceFX asset and the fxdict take
    /// no Shipment route; a string table, an effect and a clip take theirs.
    #[test]
    fn a_rows_subject_follows_its_kind_and_type() {
        use crate::quartermaster::Subject;
        use mercs2_formats::types::*;
        let row = |type_id: u32| crate::index::AssetRow {
            hash: 1,
            type_id,
            block: 0,
            src: 0,
            others: Vec::new(),
            name: Some("x".into()),
            template: None,
            faction: None,
            started_by: None,
            archetypes: Vec::new(),
        };
        assert_eq!(subject_of(Kind::Text, &row(TYPE_ID_STRINGDB)), Subject::StringTable);
        assert_eq!(subject_of(Kind::Text, &row(TYPE_ID_FONT)), Subject::Other);
        assert_eq!(subject_of(Kind::Effect, &row(TYPE_ID_EFFECT)), Subject::Effect);
        assert_eq!(subject_of(Kind::Effect, &row(TYPE_ID_FX_DICTIONARY)), Subject::Other);
        assert_eq!(subject_of(Kind::Animation, &row(TYPE_ID_ANIMATION)), Subject::Animation);
        assert_eq!(subject_of(Kind::UiGfx, &row(TYPE_ID_CFX_PACK)), Subject::Other);
        assert_eq!(subject_of(Kind::FaceFx, &row(5)), Subject::Other);
        assert_eq!(subject_of(Kind::Texture, &row(TYPE_ID_TEXTURE)), Subject::Texture);
    }

    #[test]
    fn the_crumb_names_the_tab_the_lens_and_the_loaded_model() {
        assert_eq!(inspect_crumb(Kind::Model, None, None), ["Models"]);
        assert_eq!(inspect_crumb(Kind::Model, Some(Domain::Characters), None), ["Models", "Characters"]);
        assert_eq!(
            inspect_crumb(Kind::Model, Some(Domain::Characters), Some("pmc_hum_mattias")),
            ["Models", "Characters", "pmc_hum_mattias"]
        );
        // A Lens narrows models only, so on another tab it is not part of where you are.
        assert_eq!(inspect_crumb(Kind::Audio, Some(Domain::Characters), None), ["Audio"]);
    }

    /// F4 is "Next clip" in SHORTCUTS and on the verb bar, and was bound to nothing.
    #[test]
    fn f4_steps_the_clip_and_every_listed_key_acts() {
        assert!(matches!(shortcut_act(KeyCode::F4), Some(Act::ClipNav(1))));
        for code in [KeyCode::F3, KeyCode::F11, KeyCode::Space, KeyCode::Comma, KeyCode::Period, KeyCode::Backslash] {
            assert!(shortcut_act(code).is_some(), "{code:?} is listed in SHORTCUTS but does nothing");
        }
    }

    #[test]
    fn the_export_dialog_starts_from_the_asset_and_refuses_a_bundle_of_an_import() {
        let d = ExportDialog::new(1, "pmc_hum_mattias", None, false);
        assert_eq!(d.name, "pmc_hum_mattias");
        assert_eq!(d.format, ExportFormat::Bundle);
        assert_eq!(d.folder, PathBuf::from(EXPORT_ROOT));
        assert!(d.refusal(ExportFormat::Bundle).is_none());
        let i = ExportDialog::new(2, "import_box", None, true);
        assert_eq!(i.format, ExportFormat::Obj);
        assert!(i.refusal(ExportFormat::Bundle).is_some());
        assert!(i.refusal(ExportFormat::Obj).is_none());
    }

    #[test]
    fn an_obj_export_lands_under_the_chosen_folder_and_name() {
        let dir = std::env::temp_dir().join("m2ws_export_obj");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("tri.obj");
        std::fs::write(&src, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let md: ModelData = crate::import::import_model(&src).unwrap().into();
        let out = dir.join("chosen");
        let written = export_model_data(&md, &out, "my box/v2").unwrap();
        let expect = out.join("my_box_v2");
        assert_eq!(PathBuf::from(written), expect);
        assert!(expect.join("model.obj").is_file(), "no model.obj");
        assert!(expect.join("model.mtl").is_file(), "no model.mtl");
    }
}

/// The retail `vz.wad` the game-gated tests read: `vz_wad` in the nearest `.mercs2-local.toml`
/// (`scripts/find-vz-wad.sh --write`). Panics naming what is missing.
#[cfg(all(test, feature = "retail"))]
pub(crate) fn retail_vz_wad() -> String {
    mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{e}"))
        .to_string_lossy()
        .into_owned()
}

#[cfg(all(test, feature = "retail"))]
mod side_wad_retail_tests {
    use super::{AssetIndex, SideWad, WadStack};
    use crate::index::Kind;

    /// Inspect reads the game's other WADs beside the stack: the shell's UI movies and a language
    /// WAD's string table are rows, named by the WAD they come from, and every side WAD of the
    /// retail install opened.
    #[test]
    fn the_catalog_holds_the_shell_movies_and_a_languages_string_table() {
        let w = WadStack::open(&super::retail_vz_wad(), &[]).expect("open retail vz.wad");
        for (file, got) in &w.side_report {
            assert!(!matches!(got, SideWad::Unreadable(_)), "{file} did not open");
        }
        let index = AssetIndex::build(&w.wads, &w.side, std::collections::HashMap::new());
        let is = |src: usize, file: &str| {
            std::path::Path::new(w.source_path(src))
                .file_name()
                .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(file))
        };
        assert!(index.rows(Kind::UiGfx).iter().any(|r| is(r.src, "shell.wad")), "no UI movie from shell.wad");
        // `french` ships in shell.wad and French.wad: one row, previewing the first side WAD's copy
        // (shell.wad opens first) and naming French.wad as another source.
        let french = mercs2_formats::hash::pandemic_hash_m2("french");
        let row = index.rows(Kind::Text).iter().find(|r| r.hash == french).expect("no `french` string table");
        assert!(is(row.src, "shell.wad"), "`french` previews from {}", w.source_path(row.src));
        assert!(row.others.iter().any(|&s| is(s, "french.wad")), "`french` does not name French.wad");
    }

    /// A texture vz.wad and shell.wad both ship (`_shell_font_glyphs_f0`, IDENTICAL in
    /// [`docs/fixpack/wad_duplicate_inventory.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/fixpack/wad_duplicate_inventory.md)) lists both copies, previews vz.wad's, reads the
    /// same from either, and is not marked as differing.
    #[test]
    fn a_texture_in_two_wads_offers_both_copies() {
        let mut w = WadStack::open(&super::retail_vz_wad(), &[]).expect("open retail vz.wad");
        let index = AssetIndex::build(&w.wads, &w.side, std::collections::HashMap::new());
        let hash = mercs2_formats::hash::pandemic_hash_m2("_shell_font_glyphs_f0");
        let row = index.textures().iter().find(|r| r.hash == hash).expect("no _shell_font_glyphs_f0 row").clone();
        assert_eq!(row.src, 0, "previews from {}", w.source_path(row.src));
        let copies = super::texture_copies(&mut w, hash, row.src, &row.others);
        assert!(copies.len() >= 2, "{copies:?}");
        assert!(copies.iter().any(|&(s, _)| w.source_path(s).to_ascii_lowercase().ends_with("shell.wad")));
        assert!(copies.iter().all(|&(_, differs)| !differs), "{copies:?}");
    }
}

#[cfg(all(test, feature = "retail"))]
mod depot_anim_retail_tests {
    use super::{advance_clip, load_model_data, ClipAnim, WadStack};

    /// The Depot's clip, built from a shipped animation asset's own container (its `data` and
    /// `trnm`, as a replace of it reads them and as an author ships them), binds and poses Mattias
    /// exactly as the clip Inspect loads from the game's animgroups under the same hash: the
    /// validated idle (`docs/modernization/locomotion_clips.md`).
    #[test]
    fn a_clip_from_its_files_poses_as_the_clip_loaded_by_hash() {
        let wad = super::retail_vz_wad();
        let mut w = WadStack::open(&wad, &[]).expect("open retail vz.wad");
        let md = load_model_data(&mut w, mercs2_formats::hash::pandemic_hash_m2("pmc_hum_mattias")).unwrap_or_else(|e| panic!("{e}"));
        let hier: Vec<u32> = md.skin.rig.iter().map(|b| b.name_hash).collect();
        let idle = 0x24F8_C8E6;
        let by_hash = w.clip_for_rig(&hier, idle).expect("the idle binds to Mattias");
        let shipped = crate::depotanim::read_shipped(&[std::path::PathBuf::from(&wad)], "0x24F8C8E6").unwrap_or_else(|e| panic!("{e}"));
        let from = ClipAnim::from_sources(&shipped.clip.clip, &shipped.clip.trnm, &hier, idle).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(from.track_to_hier, by_hash.track_to_hier);
        assert_eq!(from.num_transform_tracks, by_hash.num_transform_tracks);
        assert!(from.track_to_hier.iter().filter(|t| t.is_some()).count() > 20, "the idle binds most of the rig");
        let dur = by_hash.clip.duration;
        assert_eq!(from.clip.duration, dur);
        for k in 0..8 {
            let t = dur * k as f32 / 8.0;
            assert_eq!(from.clip.sample_local(t), by_hash.clip.sample_local(t), "at {t} s");
        }
    }

    #[test]
    fn a_clip_loops_or_holds_at_its_end() {
        assert!(advance_clip(0.9, 0.2, 1.0, true).1);
        assert!((advance_clip(0.9, 0.2, 1.0, true).0 - 0.1).abs() < 1e-5);
        assert_eq!(advance_clip(0.9, 0.2, 1.0, false), (1.0, false));
        assert_eq!(advance_clip(0.2, 0.2, 1.0, false), (0.4, true));
    }
}

#[cfg(all(test, feature = "retail"))]
mod texture_shot_retail_tests {
    use super::{load_model_data, shot_render_state, WadStack};
    use mercs2_formats::hash::pandemic_hash_m2 as m2;

    /// A texture preview's render draws a model that is no kit at a placed instance's state, and a kit
    /// at the first outfit of its templates that shows a part wearing the texture: the casual kit's
    /// baseball cap is drawn under an outfit that shows it, not under the first outfit of all.
    #[test]
    fn a_render_draws_an_outfit_that_shows_the_texture() {
        let mut w = WadStack::open(&super::retail_vz_wad(), &[]).expect("open retail vz.wad");
        let boss = m2("al_hum_boss");
        let md = load_model_data(&mut w, boss).unwrap_or_else(|e| panic!("{e}"));
        let (_, outfit) = shot_render_state(&mut w, boss, &md.draws, m2("al_hum_boss_ub")).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(outfit, "", "al_hum_boss is no kit");

        let kit = m2("civ_hum_super_casual");
        let cap = m2("civ_hum_baseballcap");
        let md = load_model_data(&mut w, kit).unwrap_or_else(|e| panic!("{e}"));
        assert!(md.draws.iter().any(|d| d.textures.contains(&cap)), "the kit has a draw wearing the cap");
        let (rs, outfit) = shot_render_state(&mut w, kit, &md.draws, cap).unwrap_or_else(|e| panic!("{e}"));
        eprintln!("civ_hum_super_casual wearing civ_hum_baseballcap{outfit}");
        assert!(outfit.starts_with(", outfit "), "{outfit}");
        assert!(md.draws.iter().any(|d| rs.node_visible(d.node) && d.textures.contains(&cap)), "the outfit shows the cap");
    }
}

#[cfg(all(test, feature = "retail"))]
mod kit_parts_retail_tests {
    use super::{kit_outfits_with, kit_part_names, load_kit_templates, load_model_data, AssetIndex, WadStack};

    /// Every retail kit's parts are named and every template's outfits pick each part at most
    /// once, so a slot never offers a part another slot of the same outfit holds. The casual kit's
    /// names are its textures (`kit_templates 0xB0A0930E --profiles` lists its 21 parts).
    #[test]
    fn every_kit_names_its_parts() {
        let mut w = WadStack::open(&super::retail_vz_wad(), &[]).expect("open retail vz.wad");
        let names = crate::index::load_all_names().unwrap_or_else(|e| panic!("{e}"));
        let index = AssetIndex::build(&w.wads, &w.side, names);
        let templates = load_kit_templates(&mut w).unwrap_or_else(|e| panic!("{e}"));
        let mut models: Vec<u32> = templates.kits.iter().map(|t| t.model).collect();
        models.sort();
        models.dedup();
        assert!(models.len() >= 30, "only {} kit models", models.len());
        for &m in &models {
            let kit = kit_outfits_with(&mut w, m, &templates.kits).unwrap_or_else(|e| panic!("0x{m:08X}: {e}")).expect("a MIXR");
            let md = load_model_data(&mut w, m).unwrap_or_else(|e| panic!("0x{m:08X}: {e}"));
            let sm = md.machine.as_ref().unwrap_or_else(|| panic!("kit 0x{m:08X} has no state machine"));
            let parts = kit_part_names(&kit.mixr, sm, &md.hier_nodes, &md.draws, &index).unwrap_or_else(|e| panic!("0x{m:08X}: {e}"));
            assert_eq!(parts.len(), kit.mixr.parts.len(), "0x{m:08X}");
            assert!(parts.iter().all(|p| !p.short.is_empty()), "0x{m:08X}: {parts:?}");
            for (i, p) in parts.iter().enumerate() {
                assert!(parts.iter().skip(i + 1).all(|q| q.short != p.short), "0x{m:08X}: two parts read {:?}", p.short);
            }
            // 0x3C9A5987: a business-suit kit; parts 5 and 6 both draw `civ_hum_business_ubb`.
            if m == 0x3C9A_5987 {
                assert_eq!((parts[5].short.as_str(), parts[6].short.as_str()), ("business_ubb · part 5", "business_ubb · part 6"));
            }
            for t in &kit.templates {
                let Ok((_, picks)) = kit.mixr.template_picks(t) else { continue };
                // A slot dropdown shows one part per outfit: no outfit picks twice from one slot.
                let slots = mercs2_formats::mixr::slots(&picks);
                for o in &picks {
                    for s in &slots {
                        let n = o.iter().filter(|p| s.contains(&p.part)).count();
                        assert!(n <= 1, "0x{m:08X} {:?} picks {n} parts of slot {s:?}: {o:?}", t.label());
                    }
                }
            }
            if let Ok(dump) = std::env::var("KIT_PARTS_DUMP") {
                use std::io::Write;
                let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&dump).unwrap_or_else(|e| panic!("{dump}: {e}"));
                for (i, p) in parts.iter().enumerate() {
                    writeln!(f, "0x{m:08X}\t{i}\t{}\t{}", p.short, p.full).unwrap();
                }
            }
            if m == mercs2_formats::hash::pandemic_hash_m2("civ_hum_super_casual") {
                let short: Vec<&str> = parts.iter().map(|p| p.short.as_str()).collect();
                assert_eq!(&short[..4], ["casual_head_a + casual_hair_a", "casual_b_head", "casual_head_c", "casual_head_d + casual_mustache_d"]);
                assert_eq!(short[19], "baseballcap");
                assert_eq!(parts[0].full, "civ_hum_casual_head_a + civ_hum_casual_hair_a");
            }
        }
    }
}

#[cfg(test)]
mod take_step_tests {
    use super::take_step;

    #[test]
    fn a_take_plays_once_and_ends() {
        assert_eq!(take_step(1.0, 0.5, 4.0, false), Some(1.5));
        assert_eq!(take_step(3.9, 0.2, 4.0, false), None);
    }

    #[test]
    fn a_repeating_take_goes_back_to_its_start() {
        assert_eq!(take_step(3.9, 0.2, 4.0, true), Some(0.0));
    }
}

#[cfg(all(test, feature = "retail"))]
mod facefx_retail_tests {
    use super::{load_kit_templates, AssetIndex, Kind, WadStack};
    use mercs2_engine::anim::facefx::FaceRig;
    use mercs2_formats::facefx::parse_actor_container;
    use mercs2_formats::hash::pandemic_hash_m2 as m2;
    use mercs2_formats::types::TYPE_HASH_FACEFX_ACTOR;

    /// Every anim set in the WADs has a speaker, and that speaker's model carries every face bone
    /// of its actor, so a set opens on its own character and never on anyone else.
    #[test]
    fn every_set_opens_on_a_model_with_its_face() {
        let mut w = WadStack::open(&super::retail_vz_wad(), &[]).expect("open retail vz.wad");
        let templates = load_kit_templates(&mut w).unwrap_or_else(|e| panic!("{e}"));
        let cast = w.face_cast(&templates.all).unwrap_or_else(|e| panic!("{e}"));
        let index = AssetIndex::build(&w.wads, &w.side, std::collections::HashMap::new());
        let sets: Vec<u32> = index.rows(Kind::FaceFx).iter().filter(|r| r.type_id != 34).map(|r| r.hash).collect();
        assert_eq!(sets.len(), 86, "retail's anim sets");
        for set in sets {
            let s = cast.sets.get(&set).unwrap_or_else(|| panic!("0x{set:08X}: no script binds it")).as_ref().unwrap_or_else(|e| panic!("{e}"));
            let actor = w.typed_container(TYPE_HASH_FACEFX_ACTOR, s.actor).unwrap_or_else(|e| panic!("{e}"));
            let actor = parse_actor_container(&actor).unwrap_or_else(|e| panic!("{e}")).root;
            let rig = FaceRig::new(&actor).unwrap_or_else(|e| panic!("{e}"));
            let c = w.extract_container(s.model).unwrap_or_else(|e| panic!("{}: {e}", s.template));
            let hier = mercs2_formats::orchestrator::parse_hier(&c);
            for b in rig.bone_names() {
                assert!(hier.iter().any(|n| n.hash == m2(b)), "{} (0x{:08X}) has no {b}", s.template, s.model);
            }
        }
        let jen = cast.sets[&m2("OIL02_Contract_Briefing_Jennifer")].as_ref().expect("Jennifer's set");
        assert_eq!((jen.model, jen.actor), (m2("pmc_hum_jen"), m2("pmc_hum_jennifer")));
        let fiona = cast.sets[&m2("Global_Job_Briefing_Fiona")].as_ref().expect("Fiona's set");
        assert_eq!((fiona.template.as_str(), fiona.actor), ("Fiona Taylor", m2("pmc_hum_fiona")));
    }
}

#[cfg(all(test, feature = "retail"))]
mod vehicle_class_retail_tests {
    use super::{load_kit_templates, AssetIndex, WadStack};
    use mercs2_formats::hash::pandemic_hash_m2 as m2;

    /// With no name table at all, retail's templates still class the models they name: the pirate
    /// technical (`T300`), the three cars no name is known for (`RTR (crappy)`, `RTR (racing)`,
    /// `Valiant (4door)`), and every other model of a template with vehicle physics. The support
    /// aircraft's templates carry none, so only a name classes them.
    #[test]
    fn the_templates_class_retails_vehicles_with_no_name_table() {
        let mut w = WadStack::open(&super::retail_vz_wad(), &[]).expect("open retail vz.wad");
        let templates = load_kit_templates(&mut w).unwrap_or_else(|e| panic!("{e}"));
        let mut index = AssetIndex::build(&w.wads, &[], std::collections::HashMap::new());
        index.add_kit_templates(&templates);
        let class = |h: u32| {
            index.models().iter().find(|r| r.is(h, None)).unwrap_or_else(|| panic!("0x{h:08X}: no model row")).vehicle_class()
        };
        for h in [0x1967_6216, 0x3CAC_72AB, 0x9C3D_4104, 0x95F4_BA55] {
            assert_eq!(class(h), Some("car"), "0x{h:08X}");
        }
        assert_eq!(class(m2("vz_veh_helicopter_mi35hind")), Some("helicopter"));
        assert_eq!(class(m2("gr_veh_apc_m113")), Some("tank"));
        assert_eq!(class(m2("vz_veh_boat_patrol")), Some("boat"));
        assert_eq!(class(m2("al_veh_plane_a10")), None);
        let vehicles = index.models().iter().filter(|r| r.template.is_none() && r.vehicle_class().is_some()).count();
        assert_eq!(vehicles, 161, "retail's models of a template with vehicle physics");
    }
}

#[cfg(all(test, feature = "retail"))]
mod export_retail_tests {
    use super::{export_bundle_by_hash, AssetIndex, WadStack};

    /// The Export dialog's Lossless bundle writes under the folder and name chosen in it.
    #[test]
    fn a_bundle_export_lands_under_the_chosen_folder_and_name() {
        let wad = super::retail_vz_wad();
        let w = WadStack::open(&wad, &[]).expect("open retail vz.wad");
        let index = AssetIndex::build(&w.wads, &w.side, std::collections::HashMap::new());
        let out = std::env::temp_dir().join("m2ws_export_bundle");
        let _ = std::fs::remove_dir_all(&out);
        let name = "global_weapon_aarocket";
        let hash = mercs2_formats::hash::pandemic_hash_m2(name);
        let written = export_bundle_by_hash(&wad, &[], hash, name, "rocket copy", &index, &out, None)
            .unwrap_or_else(|e| panic!("{e}"));
        let expect = out.join("rocket_copy");
        assert_eq!(std::path::PathBuf::from(written), expect);
        assert!(expect.join("manifest.json").is_file(), "no manifest.json under {}", expect.display());
    }
}

#[cfg(all(test, feature = "retail"))]
mod string_table_retail_tests {
    use super::WadStack;
    use mercs2_formats::stringdb::key_hash;

    /// `english` resolves through the WAD stack and the save's loadout keys read as the game shows
    /// them. Expected text from `mercs2_probe --bin stringdb_dump --filter english` on retail vz.wad.
    #[test]
    fn english_table_names_the_loadout_keys() {
        let wad = super::retail_vz_wad();
        let mut w = WadStack::open(&wad, &[]).expect("open retail vz.wad");
        let t = w.string_table("english").expect("english string table");
        assert_eq!(t.len(), 18_299);
        for (key, text) in [
            ("[vehicle.wz10]", "Warsong Attack Helicopter"),
            ("[support.airstrike.bunkerbuster.name]", "Bunker Buster"),
            ("[vehicle.veyronassault]", "The Urban Commando"),
        ] {
            assert_eq!(t.get(&key_hash(key)).map(String::as_str), Some(text), "{key}");
        }
    }

    /// The save's carried-weapon keys name their `worldentity` templates.
    #[test]
    fn worldentity_names_the_carried_weapon_templates() {
        let wad = super::retail_vz_wad();
        let mut w = WadStack::open(&wad, &[]).expect("open retail vz.wad");
        let names = w.template_names().expect("worldentity template names");
        for (key, name) in [
            (0x8000_5FD3u32, "C4"),
            (0x8000_6ED0, "Fuel-Air RPG"),
            (0x8000_569E, "Light MG"),
            (0x8000_2331, "Grenade"),
        ] {
            assert_eq!(names.get(&key).map(String::as_str), Some(name), "0x{key:08X}");
        }
    }

    /// The mission, reward and flow scripts come out of the resident and scripts_vz blocks as LuaQ
    /// the game's own VM accepts.
    #[test]
    fn mission_scripts_resolve_as_loadable_bytecode() {
        let wad = super::retail_vz_wad();
        let mut w = WadStack::open(&wad, &[]).expect("open retail vz.wad");
        let lua = mercs2_engine::script::mercs2_luac::rt::Lua::new().unwrap();
        for name in ["wifmissiondata", "wifmissionflow", "mrxrewarddata", "mrxmissionflow"] {
            let code = w.script_bytecode(name).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(&code[..4], b"\x1bLua", "{name}");
            lua.load(&code).set_name(name).into_function().unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
}

#[cfg(all(test, feature = "retail"))]
mod picker_lists_retail_tests {
    use super::{AssetIndex, WadStack};
    use crate::kindform::{List, Sources};

    /// `ui_hud`'s soundbank, sounddb and wavebank rows share the bank's hash, and the catalog's Audio
    /// category keeps one row per hash; the soundbank and wavebank pickers each still hold it.
    #[test]
    fn the_sound_pickers_hold_a_bank_whose_tables_share_its_hash() {
        let w = WadStack::open(&super::retail_vz_wad(), &[]).expect("open retail vz.wad");
        let index = AssetIndex::build(&w.wads, &w.side, std::collections::HashMap::new());
        let s = Sources { index: Some(&index), corpus: &[], names: None, levels: &[] };
        assert!(List::SoundBanks.holds(&s, "ui_hud").unwrap(), "ui_hud is not in the soundbank list");
        assert!(List::WaveBanks.holds(&s, "ui_hud").unwrap(), "ui_hud is not in the wavebank list");
    }
}
