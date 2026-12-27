//! The engine's implementation of the script host's `EngineHost` seam.
//!
//! This is where the game's Lua meets the engine: `mercs2_script` owns the VM + the `Pg.Spawn` /
//! `Object.*` binding *mechanism*; here the engine provides the *behavior*. The game's Lua calls
//! `MrxUtil.SpawnActor(...)` (→ `Pg.Spawn` + `Object.*`); those bindings drive [`GameScriptHost`].
//!
//! `Pg.Spawn` registers the entity inside the call, as retail does: its key, SceneObject row and grid
//! entry, and its activation when a viewer is in range ([`crate::game_world::StreamingWorld::spawn`],
//! through the executor the loop attaches with [`GameScriptHost::attach_stream`]). Its ECS entity
//! follows at the executor's next presented step, which owns the `Scene` the model loads into.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::audio::{AudioEngine, CueError, CueHandle};
use mercs2_core::random::Lcg;
use mercs2_core::{Entity, GuidMap, Transform, World};
use mercs2_formats::hash::pandemic_hash_m2;
use crate::script::{EngineHost, ScriptHost};

/// The save the master script's `LoadSingleton(tSaveData)` reads on boot: the `.profile`'s
/// `SaveSingleton` payload, whole.
///
/// **This type is what decides where a boot starts.** `vz/xQ!L.lua:634-686` branches on whether it got a
/// save table at all:
///
/// * `nil` (**new game**) → `sMissionId = "VzaCon001"` →
///   `WifMissionFlow.GetMissionStartLocations("VzaCon001")` → `{"VzaCon001_Start1"}` (the opening
///   contract's own `tStartLocations`, `vz/wifmissiondata.lua:763`).
/// * a table **with `tRetryLocations`** (**resuming mid-contract**) → the contract's checkpoint
///   marker(s), `_bLoadIntoWorld` — the hero resumes in the world at the checkpoint. `_bPmcRequired`
///   stays false, so this does NOT enter the PMC (correct for a pre-PMC / in-progress save).
/// * a table **without `tRetryLocations`** (**resuming at the hub**) → `{"Pmc_Entry1", "Pmc_Entry2"}`
///   with `_bPmcRequired = true` — the PMC HQ entrance, then teleported inside. This is the reason a
///   between-contracts save resumes at the HQ.
///
/// Getting these branches wrong is what made a resume misfire: collapsing them made "New Game" open
/// inside the PMC, and dropping [`retry_locations`](Self::retry_locations) made every mid-contract
/// resume fall through to `Pmc_Entry1` (the sea-level HQ marker) and land in the water. Nothing here is
/// a coordinate: the flow yields marker NAMES, which `CreatePlayerCharacter` resolves through
/// `Pg.GetGuidByName` against live world entities.
///
/// Retail's `Pg.LoadGame("InitialSaveData")` (`0x5D7D30` → `0x5A4520`) with a profile loaded unpacks the
/// profile's save (`[0x1176054]+0x470`) and hands `LoadSingleton` the table its `return { … }` chunk makes
/// ([`docs/reverse_engineer/save_serialize_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/save_serialize_code_map.md) §1, §2.1);
/// the save manager ([`crate::save_manager`]) holds [`packed`](Self::packed) for it.
#[derive(Clone, Debug, PartialEq)]
pub struct BootSaveState {
    /// The `.profile`'s packed save from `0x45C`: the `htonl` header and the zlib stream of the
    /// `SaveSingleton` text (a bare `{ … }`).
    pub packed: Vec<u8>,
    /// `tSaveData.tRetryLocations`, decoded — the active contract's retry-checkpoint marker(s). Present
    /// ONLY for a save taken mid-contract; a between-contracts (PMC hub) save omits it. The master
    /// script's `LoadSingleton` (`vz/xQ!L.lua:645-652`) branches on it from the payload; it is decoded
    /// here for the engine's own choices that follow that branch (the interior boot, the boot log):
    ///
    /// * **non-empty** (mid-mission) → `_bLoadIntoWorld`, hero spawns at the checkpoint marker in the
    ///   world — it does NOT take the PMC path, and `_bPmcRequired` stays false.
    /// * **empty** (at the hub) → `{"Pmc_Entry1","Pmc_Entry2"}` + `_bPmcRequired = true` — the PMC HQ
    ///   entrance, then teleported inside via `WifPmcInterior.Enter`/`MrxHq._TeleportHero`.
    pub retry_locations: Vec<String>,
    /// The profile's upgrade tier, header `@0x4E` = runtime profile `+0x62` (`mercs2_formats::save`'s
    /// `upgrade_index`): the join's `iUpgrade`.
    pub upgrade: u8,
    /// The profile's costume, header `@0x4F` = runtime profile `+0x63` (`costume_index`; a memory
    /// capture of a loaded save holds the header byte there): what `OnPlayerJoined` reads back through
    /// `Player.GetProfileCostume` (`mrxplayer.lua:179`).
    pub costume: u8,
}

impl BootSaveState {
    /// The boot save of a parsed `.profile`: its payload, decompressed, and its header's look bytes.
    pub fn from_profile(profile: &mercs2_formats::save::Profile) -> Result<BootSaveState, String> {
        let table = profile.decompress_lua()?;
        let state = mercs2_formats::save::parse_save_state(&String::from_utf8_lossy(&table))?;
        Ok(BootSaveState {
            packed: profile.raw_bytes()[mercs2_formats::save_write::OFF_BLOB_VERSION..].to_vec(),
            retry_locations: state.retry_locations,
            upgrade: profile.upgrade_index,
            costume: profile.costume_index,
        })
    }
}

/// The engine side of the script seam: Lua drives it. It holds no GPU state, and only **shared**
/// (`Rc<RefCell>`) handles to the ECS World, the guidmap and the streaming executor — so it still lives
/// behind the VM's `RefCell` while its `Object.*`/`Pg.*` bodies resolve against LIVE entities instead of
/// shadow tables (see [`attach_world`](Self::attach_world), [`attach_stream`](Self::attach_stream)).
pub struct GameScriptHost {
    /// `Object.SetName` names: name → guid.
    by_name: HashMap<String, u64>,
    /// The frame's pressed, held and released pad bits, from the input record ([`EngineHost::set_pad_bits`]).
    pad_bits: (u64, u64, u64),
    /// The last `Object.SetName` name of each guid.
    object_names: HashMap<u64, String>,
    /// The template name each `Pg.Spawn` by name was given.
    spawn_templates: HashMap<u64, String>,
    /// The worldentity's `NodeHealth` rows by guid or template ([`Self::set_node_health_rows`]): what an object's
    /// RuntimeNodeHealth row is made of (`0x4CFED0`).
    node_health_rows: std::collections::BTreeMap<u32, Vec<crate::combat::damage::PartHealth>>,
    /// The streaming executor `Pg.Spawn` registers runtime entities in; `None` until the loop attaches
    /// it, and `Pg.Spawn` is then an error.
    stream: Option<Rc<RefCell<crate::game_world::StreamingWorld>>>,
    level: String,
    /// The live ECS World (single source of truth), shared with the frame loop. `None` when the host is
    /// constructed standalone (tests) — those keep the shadow-table fallbacks below. When attached,
    /// position/state reads resolve against live entities through [`guids`](Self::guids).
    world: Option<Rc<RefCell<World>>>,
    /// The world's entity-key registry ([`docs/reverse_engineer/object_entity_core_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/object_entity_core_code_map.md) §4.0):
    /// the name index, SceneObject rows, layer records, LandingZone rows, key ↔ entity links and the
    /// runtime key counter. Shared with the streaming executor and the frame loop ([`guids`](Self::guids)).
    guids: Rc<RefCell<GuidMap>>,
    /// The runtime key of the hero character the boot possesses before its `Pg.Spawn` (see
    /// [`hero_key`](Self::hero_key)).
    hero: u64,
    /// The live audio system the game's `Sound.*` / music Lua drives. **Shared** (`Rc<RefCell>`) so the
    /// game loop ticks the SAME engine each frame (`GameplaySystems::tick_audio`) that the Lua
    /// `EngineHost` forwarding cues into — one `mercs2_audio` stack, driven from both sides.
    audio: Rc<RefCell<AudioEngine>>,
    /// The level's mounted WAD stack the sound banks Lua asks for are read from
    /// ([`serve_sound_banks`](Self::serve_sound_banks)); shared with the level's script loader.
    sound_assets: Option<Rc<RefCell<crate::asset::AssetSource>>>,
    /// The game's global random state (`DAT_00DFCBAC`, `mercs2_core::random`): the ONE game-wide
    /// instance, starting at `GAME_RNG_SEED`. Every system that mirrors a draw the exe takes from it
    /// takes it from here ([`game_rng`](Self::game_rng)), so the draws interleave in one sequence as
    /// in the game; the sound emitter jitter ([`update_sound_emitters`](Self::update_sound_emitters))
    /// is one.
    game_rng: Rc<RefCell<Lcg>>,
    /// The AI mechanism the game's `Ai.*` Lua drives: the recovered 1024-slot action ring + the
    /// `[-100,100]` relation matrix (`crate::ai::AiWorld`, AI code map §8). `Ai.Goal` posts to the ring;
    /// `Ai.SetRelation`/`GetRelation` read/write the matrix. Per-entity perception records are ticked
    /// over the ECS world by the runtime, not here. One instance: the runtime ticks this same
    /// `AiWorld` ([`ai_world`](Self::ai_world)).
    ai: Rc<RefCell<crate::ai::AiWorld>>,
    /// The winch owners of the Havok step ([`Self::attach_winches`]).
    winches: Option<Rc<RefCell<mercs2_vehicle::winch::Winches>>>,
    /// Per-actor `AiBehavior` restriction flags set by `Ai.SetState` (keyed by actor GUID).
    ai_states: std::collections::HashMap<u64, crate::ai::AiBehavior>,
    /// The faction/reputation manager the game's `Ai.AddInfraction`/`SetInfractionMultiplier`/attitude
    /// Lua drives — the recovered combat→faction mood bridge + `[-100,100]` relation model
    /// (`crate::faction::FactionWorld`, faction code map). Seeded with the recovered initial relations.
    faction: crate::faction::FactionWorld,
    /// The living-world population/spawner manager the game's `Ai.TweakAttachedSpawners*`/spawn-list Lua
    /// drives (`crate::population::PopulationWorld`, world-streaming/AI code maps §7). One instance:
    /// the runtime ticks this same `PopulationWorld` ([`population_world`](Self::population_world)).
    population: Rc<RefCell<crate::population::PopulationWorld>>,
    /// The hero template name the boot spawns (`chris`/`mattias`/`jen`), for the fired boot flow.
    hero_character: String,
    /// The player concern (`crates/mercs2_player`): the ≤2-slot roster, the one profile/economy
    /// singleton, the global disguise gate, the boundary sets and the callback registry.
    ///
    /// Replaces the former inline `cash`/`fuel`/`fuel_capacity` scalars, the `player_character` map and
    /// the untyped `player_modes`/`player_scalars` HashMaps. The script host owns it (rather than
    /// `GameplaySystems`) because Lua is its primary driver; the tick reaches it by reference.
    ///
    /// One cell, shared with the streaming world ([`attach_stream`](Self::attach_stream)): its roster is the
    /// Players relation (`0x00DF9BE0`, index 2 of `0x00DF9B90`) a weapon's pending owner resolves through
    /// when the weapon activates later (`FUN_0051FEE0` from the weapon listeners' completes).
    player: Rc<RefCell<mercs2_player::PlayerWorld>>,
    /// What `Human.SetState` / `Knockdown` / `DoAction` asked since the game last took it ([`GameScriptHost::take_human_commands`]).
    human_commands: Vec<HumanCommand>,
    /// Per-vehicle hijack FSM (`Vehicle.Hijack*`), keyed by vehicle GUID — the engine-owned state the
    /// mission Lua drives through its lifecycle (`crate::vehicle::HijackFsm`).
    hijacks: HashMap<u64, crate::vehicle::HijackFsm>,
    /// Per-vehicle turret/rotor aim (`Vehicle.SetTurretPitch/Yaw`, `Vehicle.SpinHeli`).
    turrets: HashMap<u64, crate::vehicle::TurretAim>,
    /// Engine settings the `Sys.Set*` config surface writes and the matching `Sys.*` getters read
    /// (the game holds these; the rest of the engine reads them). `Set*`→`Get*` are real roundtrips.
    settings: SysSettings,
    /// Per-object label set (`Object.AddLabel`/`RemoveLabel`/`HasLabel`) — the tags mission Lua and the
    /// `ObjectFilter` predicate query against.
    object_labels: HashMap<u64, std::collections::HashSet<String>>,
    /// The vehicles `Vehicle.Usable(veh, false)` gave an `AiUnUsable` row (`0x5E96C0`).
    ai_unusable: std::collections::HashSet<u64>,
    /// The `ObjectFilter.*` handle registry (label boolean-expr + include/exclude sets).
    object_filters: mercs2_core::ObjectFilterRegistry,
    /// The RuntimePhysicalLink relation `0x00DF9110`: `Object.Attach`/`Detach` write it, `IsAttached`/
    /// `GetAttachedObjects` and the ray ignore-list expander read it.
    links: Rc<RefCell<mercs2_core::RuntimePhysicalLinks>>,
    /// The retained-mode HUD widget tree the `_GuiInternal.*` Lua drives (`crate::widgets::WidgetTree`).
    hud: crate::widgets::WidgetTree,
    /// The option pages' record (`crate::options`), once the front end attaches it.
    options: Option<crate::options::Options>,
    /// Display changes the option pages asked for, waiting for the window and the renderer.
    display_effects: Vec<crate::options::Effect>,
    /// The HUD world-marker set the `Gui._Marker*` Lua drives.
    markers: crate::widgets::MarkerSet,
    /// Global render/post-FX parameter state the `Atmosphere`/`Bloom`/`Graphics`/`Fade` Lua drives.
    render: mercs2_core::RenderSettings,
    /// The atmosphere regions `Graphics.Atmosphere.ChangeLineRegionSetting` /
    /// `EnableImmediatelyChangeMode` drive. **Shared** with the frame loop, which loads their data,
    /// ticks them at the hero and draws their look ([`atmosphere_regions`](Self::atmosphere_regions)).
    atmosphere: Rc<RefCell<crate::atmosphere_regions::AtmosphereRegions>>,
    /// Cinematic camera controller state the `CameraFx.*` Lua drives.
    camera_fx: CameraFxState,
    /// Per-weapon ammo state (`Weapon.*`).
    weapons: HashMap<u64, WeaponState>,
    /// The weapon event queue `0x01271990` the loadout bindings and the fire path post to (`FUN_00520DB0`). The
    /// sound translator reads it; the other readers are not ported ([`WEAPON_EVENT_SUBSCRIBERS`]).
    weapon_events: WeaponEventQueue,
    /// The sound translator's channel of it (`[[0x015386D0]]`).
    sound_channel: mercs2_core::broadcast::Channel,
    /// The minds' channel of it (`[0x14AA6F0]`, [`GameScriptHost::shots_fired`]).
    ai_channel: mercs2_core::broadcast::Channel,
    sounds: crate::sound_events::SoundTranslator,
    /// What the engine models read this frame, by vehicle.
    engine_readings: HashMap<u32, crate::audio::vehicle_engine::Reading>,
    /// The surface under each character a `sound_surface` event of this frame names, read before the drain.
    ground_surfaces: HashMap<u32, u32>,
    /// The `VehicleEngines` table: the name the scripts have loaded, and the table once read.
    vehicle_engines_wanted: Option<String>,
    vehicle_engines: Option<mercs2_formats::vehicle_engines::VehicleEngines>,
    /// The `Sounds` and `SoundsAppendix` tables: the names the scripts have loaded, and the pair once read.
    sound_tables_wanted: [Option<String>; 2],
    sound_tables: Option<mercs2_formats::sound_table::SoundTables>,
    /// Whether the `[stand-in]` line for the first post the full queue dropped has been printed.
    weapon_events_full_logged: bool,
    /// The weapons `Weapon.Reload(guid, true)` asked the reload body for, until the game takes them.
    weapon_reloads: Vec<u32>,
    /// The engine's deferred delete queue `0x016E9778`: the loadout bindings' destroy-all (`FUN_00528170`) and release
    /// (`FUN_00527380`) push their records here; the gameplay bundle's consumer drains it
    /// ([`crate::gameplay::GameplaySystems::attach_delete_queue`]).
    delete_queue: Rc<RefCell<mercs2_core::delete_queue::DeleteQueue>>,
    /// The RtAlphaAnimation list `0x17BFD38`: the run-out of a person who ran or fled (`0x596BD0`, the ambient's Tree) and
    /// `Object.FadeOut` (`0x5CDD40`) put records here; the frame steps them ([`Self::fade_list`]).
    fade_list: Rc<RefCell<crate::alpha_anim::FadeList>>,
    /// The kill queue `0x011B51A8` (`FUN_0042BE60`): `Object.Kill` (`0x005CDEC0`) pushes `{guid, 0, 0, 0, 0}`; the gameplay
    /// bundle's kill pass takes the records ([`crate::gameplay::GameplaySystems::attach_kill_queue`]).
    kill_queue: Rc<RefCell<Vec<u32>>>,
    /// The fire path's hand-offs already reported by the loadout's dismount ([`ScriptLoadout::dismount`]), once per address.
    loadout_fire_reported: RefCell<std::collections::BTreeSet<u32>>,
    /// Objects currently on fire (`Graphics.FuelTrail.Ignite`/`Extinguish`).
    burning: std::collections::HashSet<u64>,
    /// Per-object health `(current, max)` for a key with no live entity: written only by `Object.Kill` (no RuntimeHealth
    /// row is made for it). `SetHealth`, `Revive` and the damage call write a live entity's `Health` alone.
    health: HashMap<u64, (f32, f32)>,
    /// `Junk.CreateRegion` trigger regions: handle → `(center, radius)`; `region_names` maps name→handle.
    regions: HashMap<u64, ([f32; 3], f32)>,
    region_names: HashMap<String, u64>,
    next_region: u64,
    /// Alarms whose component's first byte is on (`0x17C0198`; read at `0x57956D`).
    alarms: std::collections::HashSet<u64>,
    /// The alarm queue ring `0x1236A18`: 8-byte entries `{alarm, word}`, 8 of them (the mark bytes at `0x1236A58`
    /// follow the 8 entries), posted by `0x6BC52F` from `Junk.ActivateAlarm` / `ToggleAlarm`.
    alarm_ring: Vec<(u64, u32)>,
    /// The ObjectScript each guid activated with, for the calls the engine makes into the script (`OnUse`).
    object_script_of: std::collections::HashMap<u64, u32>,
    /// Per-player designator charges (`Airstrike.*Designator`); presence = equipped.
    designators: HashMap<u64, i32>,
    /// Recorded ordnance/plane spawns (`Airstrike.Spawn*`/`Flyby`/`ConeSpawn`) for the runtime to realize.
    airstrikes: Vec<(String, [f32; 3])>,
    /// Per-human runtime flags (`Human.*` action verbs).
    human_flags: HashMap<u64, HumanFlags>,
    /// Network session state (`Net.*`), shared with the streaming world ([`Self::attach_stream`]): one source for
    /// every reader of `[0xDFBD77]` / `[0xDFBD74]`.
    net: Rc<RefCell<NetState>>,
    /// Per-object state-machine state (`ObjectState.SetState`).
    object_states_sm: HashMap<u64, String>,
    /// Active node FX emitters per object (`ObjectState.StartEmitter`/`StopEmitter`).
    emitters: HashMap<u64, std::collections::HashSet<String>>,
    /// The active mission report `(faction, delay)` (`Report.*`).
    report: Option<(u64, f32)>,
    /// Which seat GUID each human occupies (`Vehicle.EnterBySeatGuid`/`TransferToSeat`, `ForceExitSeat`).
    human_seats: HashMap<u64, u64>,
    /// Count of `[lua]` `Debug.Printf` lines the game's Lua has emitted — the ground-truth that the
    /// game code is executing against the engine (used by the boot-flow regression test).
    pub lua_log_lines: usize,
    /// Set once the game's Lua prints `GlobalExit - Complete` — loadprobe phase 20, the world-load
    /// state machine ran to completion ("world fully loaded").
    pub world_load_complete: bool,
    /// Set once every streaming layer request the master-script boot issued has been fulfilled
    /// (`MrxLayerManager` drained its op queue) — the real world-streaming milestone.
    pub world_layers_loaded: bool,
    /// Dynamic-music / DSP / audio-mode command log (`Sound.*` director config).
    sound_cmds: Vec<(String, Vec<String>)>,
    /// Replicated mission-event log (`Net.SendEvent_*` etc.) the runtime realizes locally in SP.
    net_events: Vec<(String, Vec<String>)>,
    /// The engine's loading screen ([`Self::loading_screen`]).
    loading_screen: Option<bool>,
    /// The current game state in play, as the scripts spelled it, with the ticks and the seconds it
    /// has been current ([`service_play_states`]).
    play_state: Option<(String, u32, f32)>,
    /// `[0x1175A8D]`: the pause state's enter (`0x4B9424`) and the pda state's (`0x4BD7E7`) set it, their exits
    /// (`0x4B94A6`, `0x4BD7FB`) clear it. The frame step (`0x4C1731` → `0x4F5530`) zeroes the game's dt while it is
    /// set in a game that is not networked ([`Self::paused`]).
    paused: bool,
    /// The pda state's `+8`: its enter clears it (`0x4BD7D3`), its exit sets it (`0x4BD802`), and its update asks
    /// for `ingame` while it is set (`0x4BD815`).
    pda_state_left: bool,
    /// `[0xED4574]+0x18`: the frames left in which the keyboard writes the menu actions 25..34 instead of the ini
    /// actions (`0x4FA768`); the states that read menus set it to 2 ([`Self::menu_keys`]).
    menu_key_frames: u32,
    /// `[0x1175F2F]`: `ChangeShellState` (`0x5C3740`) writes it, the shell's enter sets it (`0x4B8B3E`), its exit
    /// clears it (`0x4B8CE9`); the pump reads it at its start (`0x4C09CC`).
    shell_state: bool,
    /// The unloading state (vtable `0xBB01B4`): its step `+8`, seconds `+0xC` and frames `+0x10`.
    unloading: Unloading,
    /// `[0x1175A7D]`: `Pg.ResetSingletonDone` (`0x5D4BE0`) sets it; the unloading's third step clears it.
    reset_singleton_done: bool,
    /// `[0x1175A94]`: the unloading's 13th step asks RunFrame's device reset with 1; RunFrame answers 2 at its next
    /// start (`0x630F02..0x630F26`), and the 14th step waits for that.
    device_reset: u32,
    /// The play session asked to leave for the front end: the `shell` state was entered (`0x4BBEA5`).
    front_end_requested: bool,
    /// `[0x1175B38]`: the mission to skip to (`Sys.SetSkipMission`); `[0xD002B9]` is whether it is empty.
    skip_mission: String,
    /// `[0x1176120]`: the player whose PDA widget `SetPlayerPDAWidget` (`0x5BA500`) last set, cleared by a 0 widget.
    pda_player: Option<u64>,
    /// `[0xED5578]`: the road graph the GPS asks for routes ([`crate::gps`]).
    pub road_graph: mercs2_ai::road_graph::RoadGraph,
    /// The GPS sends the engine owes a Flash movie, served by the stage in order ([`crate::gps::Send`]).
    pub gps_sends: Vec<crate::gps::Send>,
    /// The pause enter's pad reset (`0x4B940F` → `0x4FB580`): the next input record counts every button as
    /// held before it ([`Self::take_menu_pad_reset`]).
    menu_pad_reset: bool,
    /// `[0x1175F4C]`: the Flash widget `SetFlashPauseMenu` made the pause menu.
    pause_menu_widget: Option<u64>,
    /// `[[0x1176054]+0xA884]`: the widget the profile manager answers (`0x636280`).
    profile_widget: Option<u64>,
    /// `[[0x1176054]+0xA865]`: set when the widget came from the shell finder (`0x609940`), clear when a menu
    /// handed it over (`0x636280(widget, 0)`); picks the `onlineError` family over `onlineMessage`.
    profile_widget_found: bool,
    /// The profile manager's message box, `[0x1175FBE..0x1175FE4]` ([`Self::message_box_open`]).
    message_box: MessageBox,
    /// The boot completed a `WaitForStreaming`, whose update would have asked for `ingame` ([`service_play_states`]).
    streaming_wait_done: bool,
    /// The GUI's event queue (`[0x1175FB0]+0x5C`), taken by [`run_gui`].
    gui_posts: Vec<GuiPost>,
    /// Generic engine-command log (Hud/Object/Camera/Lti/Sys/Gui action verbs) the runtime consumes.
    script_cmds: Vec<(String, Vec<String>)>,
    /// `Graphics.Camera.SetNearFar` / `RestoreNearFar` calls not yet taken by the camera owners
    /// ([`Self::take_near_far`]).
    near_far: Vec<NearFarCall>,
    /// Each camera owner's published pose ([`Self::set_camera_pose`]): `[0x11761B0] + i·0x620 + 0x200`'s camera
    /// object as `FUN_0042EE10` reads it. `None` while no camera publishes one.
    camera_poses: [Option<crate::projection::CameraPose>; CAMERA_OWNERS],
    /// The ground reader lent for the Lua pump in progress ([`Self::lend_ground`]); `None` outside it.
    ground_lent: Option<&'static dyn GroundRead>,
    /// The Havok world lent for the Lua pump in progress ([`Self::lend_havok`]), which the winch bindings change and the
    /// ground reads read; `None` outside it.
    havok_lent: Option<*mut LentHavok<'static>>,
    /// The per-class owner lists of the game side ([`Self::attach_class_lists`]); `None` without a physics world.
    class_lists: Option<crate::havok::SharedClassLists>,
    /// The camera message ring (`0x11C2B68`) as the posts of the scripts and other systems fill it, until the
    /// camera pump takes them ([`Self::take_camera_posts`]).
    camera_posts: Vec<crate::camera_shake::CameraPost>,
    /// `Graphics.InitTinyGeometry` calls not yet taken ([`Self::take_tiny_inits`]).
    tiny_inits: u32,
    /// Requested game states (`Sys.RequestGameState`) awaiting the engine's state-machine service — the
    /// resident pump drains these and fires the matching `Event.GameStateChange` to advance `MrxState`.
    pending_game_states: Vec<String>,
    /// `Vehicle.SetParts` lamp switches `(vehicle key, part id, on)`, applied to the vehicles' node tables by the
    /// frame ([`Self::take_part_switches`]); and the part names that are not lamps, logged once each.
    pending_part_switches: Vec<(u32, u32, bool)>,
    /// The `Object` animation calls of this frame, in call order ([`Self::take_object_animations`]).
    pending_object_animations: Vec<mercs2_script::bindings::ObjectAnimation>,
unported_parts: std::collections::BTreeSet<String>,
    /// `Sys.RequiredAsset` requests not yet served (`+0x50`, count `+0x54` of the game state), as
    /// `(name, type, priority)`; [`service_required_assets`] serves them.
    required_assets: Vec<(String, String, i64)>,
    /// The priority level the processor last requested; `None` before the first.
    required_level: Option<i64>,
    /// `[0x1175A72]`, what `Sys.FinishedShell` answers: set once the front end has handed over to
    /// the world ([`BootFlow::start`]).
    finished_shell: bool,
    /// The front end's process globals ([`crate::shell::ShellLatches`]), among them `[0xCFE3A9]`, what
    /// `Sys.PlayIntroMovies` answers (`FUN_005E5F80`).
    shell_latches: crate::shell::ShellLatches,
    /// The save the boot is resuming, in the shape `xQ!L.LoadSingleton(tSaveData)` reads — `None` for a
    /// NEW GAME. This is the single input that picks the master script's boot branch, so it is also what
    /// decides the hero's start position. See [`BootSaveState`] and [`run_boot_flow`].
    boot_save_state: Option<BootSaveState>,
    /// The save manager `[0x1175F30]`: the retry save and the flags of the last load.
    save: crate::save_manager::SaveManager,
    /// Seat transitions whose `ObjectInSeat` fires on the next pump: `(occupant, vehicle, seat, action)`.
    /// Deferred because `Vehicle.Enter` is called FROM Lua, so firing inline would reenter the host
    /// mid-borrow.
    pending_seat_events: Vec<(u64, u64, String, &'static str)>,
    /// The door command ring `0x11C9E98` ([`crate::door_ring`]) with the categories its two drains hold: the door
    /// controllers' (types 0 and 1) and the native one that posts the door sounds (types 2 and 5).
    door_ring: crate::door_ring::DoorRing,
    door_controller_category: u8,
    door_sound_category: u8,
    /// Link events the host's entrance enters post (a refused enter's kind 1), for the game to put on the link queue.
    pending_link_events: Vec<crate::subscriber_queue::LinkEvent>,
    /// Riders `Vehicle.Exit(vehicle, rider, false)` asked to leave by the animated exit, for the game to start.
    pending_animated_exits: Vec<u32>,
    /// The AI's orders that are over: whose, which and whether carried out ([`Self::orders_over`]).
    pending_orders_over: Vec<(u32, u32, bool)>,
    /// `RtDamageFlags` (`0x017C0238`) as the scripts set it: per guid `[unkillable word +0x00, invincible word +0x02]`,
    /// one bit per reason ([`damage_flag_mask`]); the row goes when both words are 0 (`0x005E0580`). The words are
    /// copied to the entity's [`mercs2_combat::damage::Unkillable`] / [`mercs2_combat::damage::Invulnerable`] markers the
    /// damage applier reads ([`Self::sync_damage_flags`]).
    damage_flags: std::collections::BTreeMap<u64, [u16; 2]>,
    /// The object-death queue's records `{guid, word4, word8}` (the queue `FUN_004D5140` posts to, capacity `0x400`) the
    /// event walk has not yet taken ([`Self::post_object_death`], drained by [`pump_resident`]).
    pending_object_deaths: Vec<[u32; 3]>,
    /// The damage messages (amount above 0) the damage queue's category-0 readers have not yet taken
    /// ([`Self::post_damage_seen`], drained by [`pump_gui_checkers`]).
    pending_damage_seen: Vec<mercs2_combat::damage::DamageMessage>,
    /// The characters whose reticle has reached the unported seated-reticle cast (`0x5EF519`,
    /// [`crate::gui_reticle::Tick::vehicle_cast`]): its `[unported]` line is written once per character.
    reticle_casts_reported: RefCell<std::collections::BTreeSet<u32>>,
    /// Whether a reticle has had a target under it (`player+0x11C` above 0), whose relation and health reads are not
    /// ported: its `[unported]` line is written once.
    reticle_target_reported: std::cell::Cell<bool>,
    /// Per character: the object the reticle's relation tier was taken for, and that tier ([`Self::gui_reticle_tick`]).
    reticle_tiers: RefCell<HashMap<u32, (u32, i32)>>,
}

/// Script-driven cinematic camera controller state (`CameraFx.*`): the pose/shake/blend the camera
/// system applies. The engine owns it; the camera update reads it.
#[derive(Clone, Debug)]
pub struct CameraFxState {
    pub yaw: f32,
    pub pitch: f32,
    pub fov: f32,
    pub position: [f32; 3],
    pub lookat: [f32; 3],
    pub blending: bool,
    pub held: bool,
    /// The object the camera follows (`Follow`), 0 = none.
    pub follow_guid: u64,
    /// The selected named cinematic shot (`SetShot`).
    pub shot: String,
}

impl Default for CameraFxState {
    fn default() -> Self {
        CameraFxState {
            yaw: 0.0,
            pitch: 0.0,
            fov: 60.0,
            position: [0.0; 3],
            lookat: [0.0; 3],
            blending: false,
            held: false,
            follow_guid: 0,
            shot: String::new(),
        }
    }
}

/// Default object health when an object is first touched by a health op (no per-object stats DB yet).
const DEFAULT_MAX_HEALTH: f32 = 100.0;

/// The `cur` a write of `v` leaves in a RuntimeHealth row of `max` (`Object.SetHealth` `0x005CBEE0`, `Object.Revive`
/// `0x005CE170`): `v` clamped to `0..=max`, with the exe's order of tests (`0 <= v`, else 0; `max < v`, then `max`).
fn clamped_cur(v: f32, max: f32) -> f32 {
    if 0.0 <= v {
        if max < v { max } else { v }
    } else {
        0.0
    }
}

/// Designator charges granted by `Airstrike.EquipDesignator`/`RefillDesignator`.
const DESIGNATOR_CHARGES: i32 = 3;

/// Network session mode (`Net.*`). The offline single-player game defaults to `Server` (it is its own
/// authoritative host) with no active session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetMode {
    Offline,
    Lobby,
    Client,
    Server,
}

/// The camera owners `[0x11761B0] + 0x20 + i·0x620` a script viewport names (`SetNearFar` rejects 5
/// and more, `0x5B06A0`).
pub const CAMERA_OWNERS: usize = 5;

/// The surface reads a Lua pump lends the host ([`GameScriptHost::lend_ground`]).
pub trait GroundRead {
    /// The surface under (x, z) as `FUN_00504880` answers it (`mercs2_population::driver::surface_height`): the ground
    /// query `FUN_004423A0` at (x, z), then the waterline query `FUN_00480440` (flag 0) at (x, ground, z); a wet answer
    /// above the ground is the answer, else the ground's height.
    fn surface_height(&self, x: f32, z: f32) -> Result<f32, String>;
    /// The link count of the physics owner of `guid` (`[R + 0x50]` of `0x432740`'s answer), `None` when it has no owner
    /// (`R` null). `Event.ObjectIsReady` reads it once per test.
    fn owner_links(&self, guid: u32) -> Option<usize>;
    /// The box query `Pg.GetObjectsInArea` (`0x5D4910`) makes (`0x404480`): the physics owner (key, class
    /// `LinkOwner.type_id` = vtable `+0xE0`) of every link of every handle whose broadphase box meets `lo`..`hi`, in the
    /// broadphase's order, each owner once.
    fn owners_in_box(&self, lo: [f32; 3], hi: [f32; 3]) -> Result<Vec<(u32, i32)>, String>;
}

/// The frame's live Havok world, game side and water lent to one Lua pump to change ([`GameScriptHost::lend_havok`]): the
/// winch bindings `Object.AttachCargoToWinch` (`0x5D1FE0`) and `Object.DetachCargoFromWinch` (`0x5D21C0`) act on it as the
/// exe's do inside the call, and the ground reads read it.
pub struct LentHavok<'a> {
    pub havok_game: &'a mut crate::havok::HavokGame,
    pub havok: &'a mut mercs2_physics::hkp::HavokWorld,
    pub water: &'a crate::water_sim::WaterWorld,
}

impl GroundRead for LentHavok<'_> {
    fn surface_height(&self, x: f32, z: f32) -> Result<f32, String> {
        LentGround { havok_game: self.havok_game, havok: self.havok, water: self.water }.surface_height(x, z)
    }

    fn owner_links(&self, guid: u32) -> Option<usize> {
        LentGround { havok_game: self.havok_game, havok: self.havok, water: self.water }.owner_links(guid)
    }

    fn owners_in_box(&self, lo: [f32; 3], hi: [f32; 3]) -> Result<Vec<(u32, i32)>, String> {
        LentGround { havok_game: self.havok_game, havok: self.havok, water: self.water }.owners_in_box(lo, hi)
    }
}

/// The frame's live Havok ground and water, lent to one Lua pump. The world owns them; this borrows them for the call.
pub struct LentGround<'a> {
    pub havok_game: &'a crate::havok::HavokGame,
    pub havok: &'a mercs2_physics::hkp::HavokWorld,
    pub water: &'a crate::water_sim::WaterWorld,
}

impl GroundRead for LentGround<'_> {
    fn surface_height(&self, x: f32, z: f32) -> Result<f32, String> {
        let ground = self.havok_game.ground(self.havok, x, z)?.h;
        match self.water.waterline().query_480440([x, ground, z], 0) {
            (false, _) => Ok(ground),
            (true, water) => {
                let w = water.ok_or("FUN_00480440 answers true without the height it writes (0x5048F1)")?;
                Ok(if w > ground { w } else { ground })
            }
        }
    }

    fn owner_links(&self, guid: u32) -> Option<usize> {
        let links = self.havok_game.links.owner_links(guid);
        (!links.is_empty()).then_some(links.len())
    }

    fn owners_in_box(&self, lo: [f32; 3], hi: [f32; 3]) -> Result<Vec<(u32, i32)>, String> {
        let mut met: Vec<(u32, i32)> = Vec::new();
        for h in self.havok.in_aabb(lo, hi)? {
            let Some(l) = self.havok_game.links.get_handle(h) else { continue };
            if !met.iter().any(|m| m.0 == l.owner.guid) {
                met.push((l.owner.guid, l.owner.type_id));
            }
        }
        Ok(met)
    }
}

/// The ground point `Pg.SpawnFromCamera` and `Pg.FindPointFromCamera` take at `distance` from the eye: the eye's XZ plus
/// the horizontal forward (the rotation of the view's +Z, Y dropped, normalised). A zero horizontal forward reads as +X,
/// the fix-up `0x5D6010` makes when both components are 0 (`0x5D6367..0x5D63C7`). Returns (x, z).
pub fn camera_ground_point(pose: &crate::projection::CameraPose, distance: f32) -> (f32, f32) {
    use mercs2_core::glam::{Quat, Vec3};
    let q = Quat::from_array(pose.quat).normalize();
    let f = q.mul_vec3(Vec3::Z);
    let (mut fx, fz) = (f.x, f.z);
    if fx == 0.0 && fz == 0.0 {
        fx = 1.0;
    }
    let len = (fx * fx + fz * fz).sqrt();
    (pose.pos[0] + fx / len * distance, pose.pos[2] + fz / len * distance)
}

/// What a near/far call asks of camera owner `viewport`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NearFar {
    /// `SetNearFar(vp, near, far [, t])`.
    Set { near: f32, far: f32 },
    /// `RestoreNearFar(vp [, t])`.
    Restore,
}

/// One `Graphics.Camera.SetNearFar` / `RestoreNearFar` call: the owner, what it asks, and the blend
/// time `t` (0 when omitted, `0x5B06A9`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NearFarCall {
    pub viewport: usize,
    pub what: NearFar,
    pub seconds: f32,
}

impl NearFarCall {
    /// The call from its recorded arguments: the viewport read as an integer (`0x59F820`), the planes
    /// and the time as floats (`0x59F780`). A negative viewport reads as a large unsigned one, which
    /// the binding rejects.
    fn parse(verb: &str, args: &[String]) -> Result<NearFarCall, String> {
        let num = |i: usize| -> Result<f32, String> {
            let s = args.get(i).ok_or_else(|| format!("argument {} is missing", i + 1))?;
            s.parse::<f32>().map_err(|e| format!("argument {} {s:?}: {e}", i + 1))
        };
        let vp = num(0)?;
        let viewport = if vp < 0.0 { usize::MAX } else { vp as usize };
        let (what, t_at) = match verb {
            "Graphics.Camera.SetNearFar" => (NearFar::Set { near: num(1)?, far: num(2)? }, 3),
            _ => (NearFar::Restore, 1),
        };
        // Omitted, or nil (recorded as an empty argument), the time reads 0.
        let seconds = match args.get(t_at) {
            None => 0.0,
            Some(s) if s.is_empty() => 0.0,
            Some(_) => num(t_at)?,
        };
        Ok(NearFarCall { viewport, what, seconds })
    }
}

/// Network session state the `Net.*` surface drives.
#[derive(Clone, Debug)]
pub struct NetState {
    pub mode: NetMode,
    pub active: bool,
    pub multiplayer: bool,
    pub host_name: String,
    /// `Net.IsEnabled` (`[0xDFBD74]`), set in single player too
    /// ([`docs/reverse_engineer/hibernation_grid.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hibernation_grid.md) §6 "Runtime spawns").
    pub enabled: bool,
    /// The network manager `[0x01176170]`.
    pub session: mercs2_net::Session,
}

impl Default for NetState {
    fn default() -> Self {
        NetState { mode: NetMode::Server, active: false, multiplayer: false, host_name: String::new(), enabled: true, session: mercs2_net::Session::new() }
    }
}

/// Per-human runtime flags the `Human.*` action verbs toggle.
#[derive(Clone, Copy, Debug)]
pub struct HumanFlags {
    pub knocked_down: bool,
    pub ragdoll: bool,
    pub jostle_enabled: bool,
    pub corpse_cleanup: bool,
    pub weapon_drawn: bool,
    pub carrying: bool,
    pub grappling: bool,
    pub swimming: bool,
}

impl Default for HumanFlags {
    fn default() -> Self {
        HumanFlags {
            knocked_down: false,
            ragdoll: false,
            jostle_enabled: true,
            corpse_cleanup: true,
            weapon_drawn: false,
            carrying: false,
            grappling: false,
            swimming: false,
        }
    }
}

/// Per-weapon ammo state (`Weapon.*`).
#[derive(Clone, Copy, Debug)]
pub struct WeaponState {
    pub clip: i32,
    pub reserve: i32,
    pub max_clip: i32,
    pub max_reserve: i32,
    pub primary: bool,
    pub designator: bool,
}

impl Default for WeaponState {
    fn default() -> Self {
        WeaponState { clip: 0, reserve: 0, max_clip: 30, max_reserve: 300, primary: true, designator: false }
    }
}

/// Emit a `[bind]` line to the app log (the same stdout sink as `[world]`/`[lua]`) whenever the game's
/// Lua drives one of the recorded-command engine bindings — the ground-truth confirmation that the
/// binding surface is loaded and firing against the game's code. Args are truncated for readability.
fn log_binding(ns: &str, verb: &str, args: &[String]) {
    let shown = args.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
    let more = if args.len() > 6 { format!(", …+{}", args.len() - 6) } else { String::new() };
    println!("[bind] {ns}.{verb}({shown}{more})");
}

/// The `Sys.*` engine-config the script host owns (`Sys.SetTimeScale`/`SetTutorialsEnabled`/… write it;
/// `Sys.TutorialsEnabled`/`GetMasterScriptName`/… read it). Retail-PC defaults.
#[derive(Clone, Debug)]
pub struct SysSettings {
    /// `Sys.SetTimeScale` — `[[0x1175CDC]+0x3C]`, the sim dt's multiplier the frame step reads (`0x4F5809`).
    pub time_scale: f32,
    /// `Sys.SetMasterScriptName` — the master boot script (`GetMasterScriptName`).
    pub master_script: String,
    /// `Sys.SetTutorialsEnabled` ↔ `Sys.TutorialsEnabled`.
    pub tutorials_enabled: bool,
    /// `Sys.SetAutosaveEnabled` — gates `Sys.RequestAutosave`.
    pub autosave_enabled: bool,
    /// `Sys.SetLuaSaveVersion` — the save-format version the Lua stamps into profiles.
    pub lua_save_version: i64,
    /// `Sys.SetNumberOfViewports` — split-screen viewport count (1 on PC single-player).
    pub viewports: i64,
    /// `Sys.StartSingleplayer` — a single-player session has been started.
    pub singleplayer: bool,
}

impl Default for SysSettings {
    fn default() -> Self {
        SysSettings {
            time_scale: 1.0,
            master_script: String::new(),
            tutorials_enabled: true,
            autosave_enabled: true,
            lua_save_version: 0,
            viewports: 1,
            singleplayer: false,
        }
    }
}

/// Map the boot hero name to the EXACT object label `MrxUtil.GetCharacterIdentity(uChar)` tests —
/// the lowercase ids `"mattias"` / `"jennifer"` / `"chris"` it loops over (`mrxutil.lua:649`,
/// decompiled retail). The reimpl's hero name for Jennifer is the short `jen`
/// (`mrxplayer.lua` `_tCharacterMap.base`), so it folds to the `jennifer` label the engine expects.
/// Returns `None` for an unknown/empty hero (no label stamped, matching the pre-boot state).
fn hero_identity_label(hero: &str) -> Option<&'static str> {
    match hero.to_ascii_lowercase().as_str() {
        "mattias" => Some("mattias"),
        "chris" => Some("chris"),
        "jen" | "jennifer" => Some("jennifer"),
        _ => None,
    }
}

/// The profile's character byte for a hero: 1 Mattias, 2 Chris, 3 Jen — the values `FUN_00634810`
/// names (`SHELL.SelectCharacter.*`) and the save header's `@0x4D` stores, and the 1-based index into
/// `MrxPlayer._tCharacterMap` (`mrxplayer.lua:20-…`).
pub fn hero_index(hero: &str) -> Option<u8> {
    match hero.to_ascii_lowercase().as_str() {
        "mattias" => Some(1),
        "chris" => Some(2),
        "jen" | "jennifer" => Some(3),
        _ => None,
    }
}

/// The weapon event queue `0x01271990`: records `{weapon, hash, 0, character}` (`FUN_00520DB0`), u16 masks,
/// guard byte `0x01276190` (read `FUN_004F4050`, compaction `FUN_004F42B0`, subscribe `FUN_004F4190`; gated in
/// `mercs2_core/tests/broadcast_exe.rs`). The guard's only writer outside the VM is the init (`0x45A061`, 0),
/// so the port never closes it.
type WeaponEventQueue = mercs2_core::broadcast::BroadcastQueue<[u32; 4], u16>;

/// The weapon event queue's subscribers in the new-game and mid-mission captures (mask `0x1FF`), by bit. A
/// subscriber holds `~bit` (`FUN_004F4190`); the five held in globals were read from both captures
/// (handoff ws-weapons30 `wev_handles.txt`). Which of the other subscribe sites holds bit 0, 2 or 3 is unread.
/// Bit 7 is the sound translator's (`[[0x015386D0]]` is `~7` in both captures), the one reader the port has.
const WEAPON_EVENT_SUBSCRIBERS: [(u32, &str); 7] = [
    (0, "subscriber unread (FUN_005EAD50 +0xD4, FUN_00693A20 +0x10, 0x6A9C24 [edi+0x14] or FUN_006B4250 +0x28)"),
    (1, "subscribe 0x5010D1 into 0x1175F1C, reader FUN_0059BE00"),
    (2, "subscriber unread (FUN_005EAD50 +0xD4, FUN_00693A20 +0x10, 0x6A9C24 [edi+0x14] or FUN_006B4250 +0x28)"),
    (3, "subscriber unread (FUN_005EAD50 +0xD4, FUN_00693A20 +0x10, 0x6A9C24 [edi+0x14] or FUN_006B4250 +0x28)"),
    (5, "subscribe 0x51CE93 into 0x1532FEC, reader FUN_0051CFF0"),
    (6, "subscribe 0x4F3C63 into 0x1533068, reader FUN_004F3460"),
    (8, "subscribe 0x58B582 into 0xED9C6C, reader FUN_0058A800"),
];

/// `FUN_0051FEE0`'s Players relation lookup (`0x00DF9BE0`, index 2 of `0x00DF9B90`): the owner of `character`'s
/// row, which is the roster player possessing it. The possession attach `FUN_006A4060` writes the player's
/// `+0x20` (`0x006A422E`) and inserts the row naming the character (`0x006A42BA`) together, and the roster's
/// `character` is that `+0x20`. Character 0, or no row: 0. Both loadout hosts answer through this one lookup:
/// the script host's ([`ScriptLoadout`]) and the streaming world's, at a weapon's later activation.
pub(crate) fn players_relation_owner(players: &mercs2_player::PlayerWorld, character: u32) -> Result<u32, String> {
    let player = players.roster.by_character(u64::from(character)).map_or(0, |p| p.guid);
    u32::try_from(player).map_err(|_| format!("FUN_0051FEE0: the player 0x{player:X} of 0x{character:08X} is not a 32-bit key"))
}

impl crate::sound_events::SoundSource for GameScriptHost {
    fn character(&self) -> u32 {
        self.local_character().and_then(|c| u32::try_from(c).ok()).unwrap_or(0)
    }
    fn weapon_owner(&self, weapon: u32) -> u32 {
        use mercs2_combat::components::{RuntimeOwnerGuid, RuntimeWeapon};
        let (Some(e), Some(world)) = (self.entity_of(u64::from(weapon)), self.world.as_ref()) else { return 0 };
        let world = world.borrow();
        let row = world.get::<&RuntimeWeapon>(e).map(|r| r.owner);
        row.or_else(|_| world.get::<&RuntimeOwnerGuid>(e).map(|o| o.0)).unwrap_or(0)
    }
    fn primaries(&self, holder: u32) -> Vec<u32> {
        use mercs2_combat::components::{Equipment, EquipmentType};
        let (Some(e), Some(world)) = (self.entity_of(u64::from(holder)), self.world.as_ref()) else { return Vec::new() };
        let (world, guids) = (world.borrow(), self.guids.borrow());
        let carried = mercs2_combat::inventory::carried(&world, e).into_iter().map(|(w, _)| w);
        let primary = |w: &Entity| world.get::<&Equipment>(*w).is_ok_and(|q| q.class == EquipmentType::Primary);
        carried.filter(primary).filter_map(|w| guids.key_of(w)).collect()
    }
    fn sound_effect(&self, key: u32) -> Option<mercs2_combat::stats::SoundEffectRow> {
        self.stream.as_ref()?.borrow().sound_effect_row(key)
    }
    fn position(&self, key: u32) -> Option<mercs2_core::glam::Vec3> {
        self.position_of(u64::from(key)).map(Into::into)
    }
    fn seat_vehicle(&self, seat: u32) -> u32 {
        self.stream.as_ref().map_or(0, |s| s.borrow().seat_vehicle(seat))
    }
    fn seat_driver(&self, seat: u32) -> Option<bool> {
        Some(self.stream.as_ref()?.borrow().seat_flags(seat)?.driver)
    }
    fn character_vehicle(&self) -> Option<(u32, bool)> {
        let seat = self.stream.as_ref()?.borrow().seat_of_rider(crate::sound_events::SoundSource::character(self))?;
        Some((self.seat_vehicle(seat), self.seat_driver(seat).unwrap_or(false)))
    }
    fn engine_reading(&self, vehicle: u32) -> Option<crate::audio::vehicle_engine::Reading> {
        self.engine_readings.get(&vehicle).copied()
    }
    fn engine_vehicles(&self) -> Vec<u32> {
        self.engine_readings.keys().copied().collect()
    }
    fn held_weapon(&self, owner: u32) -> u32 {
        let (Some(e), Some(world)) = (self.entity_of(u64::from(owner)), self.world.as_ref()) else { return 0 };
        let weapon = mercs2_combat::switch::held_weapon(&world.borrow(), e);
        weapon.and_then(|w| self.guids.borrow().key_of(w)).unwrap_or(0)
    }
    fn ground_surface(&self, guid: u32) -> Option<u32> {
        self.ground_surfaces.get(&guid).copied()
    }
}

/// A vehicle owner's speeds along its forward and its side, its slots `0x430950` and `0x430990`: link 0's body's linear
/// velocity dotted with the axes of the entity's rotation `q` (slot `+0x40`, `0x4303C0` -> `0x433C90`), not the body's.
fn owner_speeds(havok: &mercs2_physics::hkp::HavokWorld, body: usize, q: [f32; 4]) -> (f32, f32) {
    use crate::audio::vehicle_engine::{owner_forward, owner_side};
    use mercs2_physics::hkp::x87::{fadd, fmul, ld, st};
    let v = havok.motion(body).linear_velocity;
    let along = |a: [f32; 3]| st(fadd(fadd(fmul(ld(v[2]), ld(a[2])), fmul(ld(v[1]), ld(a[1]))), fmul(ld(v[0]), ld(a[0]))));
    (along(owner_forward(q)), along(owner_side(q)))
}

/// What every boat's engine model reads (`FUN_005FB9D0`), by its guid. `rotation` is an entity's, by its guid.
fn boat_readings(world: &World, havok: &mercs2_physics::hkp::HavokWorld, rotation: &dyn Fn(u32) -> Option<[f32; 4]>) -> HashMap<u32, crate::audio::vehicle_engine::Reading> {
    use crate::audio::vehicle_engine::{BoatMotion, Motion, Reading};
    use mercs2_vehicle::components::{Vehicle, VehicleControls};
    let mut query = world.query::<(&Vehicle, &VehicleControls, Option<&mercs2_core::Health>, Option<&mercs2_vehicle::boat_havok::BoatHavok>)>().with::<&mercs2_vehicle::boat::Boat>();
    let readings = query.iter().map(|(vehicle, controls, health, body)| {
        let motion = body.filter(|b| havok.entities.bodies[b.body].in_world()).zip(rotation(vehicle.handle)).map(|(b, q)| {
            let (forward, side) = owner_speeds(havok, b.body, q);
            Motion::Boat(BoatMotion { throttle: controls.boat_throttle, brake: controls.boat_brake, forward, side })
        });
        (vehicle.handle, Reading { occupied: false, health: health.map(|h| h.cur / h.max), motion })
    });
    readings.collect()
}

/// What every car's engine model reads (`FUN_005FBBB0`), by its guid: the cars in the Havok world, with their actor's
/// inputs and wheels and the water on link 0.
fn car_readings(world: &World, game: &crate::havok::HavokGame, havok: &mercs2_physics::hkp::HavokWorld, rotation: &dyn Fn(u32) -> Option<[f32; 4]>) -> HashMap<u32, crate::audio::vehicle_engine::Reading> {
    use crate::audio::vehicle_engine::{CarMotion, Motion, Reading, WHEELS};
    let mut query = world.query::<(&mercs2_vehicle::components::Vehicle, Option<&mercs2_core::Health>)>();
    let readings = query.iter().filter_map(|(vehicle, health)| {
        let guid = vehicle.handle;
        let car = game.car(guid)?;
        let body = *car.bodies.first()?;
        let motion = rotation(guid).map(|q| {
            let (forward, side) = owner_speeds(havok, body, q);
            let mut motion = CarMotion { forward, side, surface: game.car_surface(havok, guid), submerged: game.buoyancy_of(body).map_or(0.0, |b| b.submerged), ..CarMotion::default() };
            if let Some(actor) = &car.actor {
                (motion.throttle, motion.brake, motion.handbrake) = (actor.throttle, actor.brake, actor.handbrake);
                motion.wheels = actor.wheels.len().min(WHEELS);
                for (spring, wheel) in motion.springs.iter_mut().zip(&actor.wheels) {
                    *spring = (wheel.extension, wheel.cast_length);
                }
            }
            Motion::Car(motion)
        });
        Some((guid, Reading { occupied: false, health: health.map(|h| h.cur / h.max), motion }))
    });
    readings.collect()
}

/// What every tank's engine model reads (`FUN_005FC4F0`), by its guid: the tanks in the Havok world, with their actor's
/// inputs and probes, link 0's angular velocity and the water on it.
fn tank_readings(world: &World, game: &crate::havok::HavokGame, havok: &mercs2_physics::hkp::HavokWorld, rotation: &dyn Fn(u32) -> Option<[f32; 4]>) -> HashMap<u32, crate::audio::vehicle_engine::Reading> {
    use crate::audio::vehicle_engine::{Motion, Reading, TankMotion};
    let mut query = world.query::<(&mercs2_vehicle::components::Vehicle, Option<&mercs2_core::Health>)>();
    let readings = query.iter().filter_map(|(vehicle, health)| {
        let guid = vehicle.handle;
        let tank = game.tank(guid)?;
        let body = *tank.bodies.first()?;
        let motion = rotation(guid).map(|q| {
            let w = havok.motion(body).angular_velocity;
            // Slot `+0x70` of the tank's owner is `0x6D5640`, which answers 0: no surface.
            let mut motion = TankMotion { forward: owner_speeds(havok, body, q).0, angular_velocity: [w[0], w[1], w[2]], submerged: game.buoyancy_of(body).map_or(0.0, |b| b.submerged), ..TankMotion::default() };
            if let Some(actor) = &tank.actor {
                (motion.throttle, motion.turn, motion.speed_ratio) = (actor.throttle, actor.turn, actor.speed_ratio);
                motion.probes = std::array::from_fn(|i| actor.probes[i].fraction);
            }
            Motion::Tank(motion)
        });
        Some((guid, Reading { occupied: false, health: health.map(|h| h.cur / h.max), motion }))
    });
    readings.collect()
}

/// What every helicopter's engine model reads (`FUN_005FBFE0`), by its guid: the helicopters in the Havok world, with
/// their actor's rotor, climb, state and `MaxFwdSpeed` (record word 1), the entity's rotation and the water on link 0.
fn heli_readings(world: &World, game: &crate::havok::HavokGame, havok: &mercs2_physics::hkp::HavokWorld, rotation: &dyn Fn(u32) -> Option<[f32; 4]>) -> HashMap<u32, crate::audio::vehicle_engine::Reading> {
    use crate::audio::vehicle_engine::{HeliMotion, Motion, Reading};
    let mut query = world.query::<(&mercs2_vehicle::components::Vehicle, Option<&mercs2_core::Health>)>();
    let readings = query.iter().filter_map(|(vehicle, health)| {
        let guid = vehicle.handle;
        let heli = game.heli(guid)?;
        let body = *heli.bodies.first()?;
        let q = rotation(guid);
        let mut motion = HeliMotion { rotation: q, forward: q.map_or(0.0, |q| owner_speeds(havok, body, q).0), submerged: game.buoyancy_of(body).map_or(0.0, |b| b.submerged), ..HeliMotion::default() };
        if let Some(actor) = &heli.actor {
            (motion.rotor, motion.climb, motion.state, motion.top_speed) = (actor.rotor, actor.climb, actor.state as u32, actor.record[1]);
        }
        Some((guid, Reading { occupied: false, health: health.map(|h| h.cur / h.max), motion: Some(Motion::Heli(motion)) }))
    });
    readings.collect()
}

/// The loadout bindings' [`mercs2_combat::inventory::LoadoutHost`]: the weapon event goes into the host's
/// queue, the owner's Players relation is the host's player roster and its link parent the host's
/// RuntimePhysicalLink relation; the port holds none of the other containers these calls need, so each
/// answers an error naming its container, and the binding stops the game with it.
struct ScriptLoadout<'a> {
    /// Borrowed per call: the attach's mark writes a render node's `+0x10`.
    guids: &'a RefCell<GuidMap>,
    events: &'a mut WeaponEventQueue,
    full_logged: &'a mut bool,
    players: &'a mercs2_player::PlayerWorld,
    /// Borrowed per call: the attach's insert goes through the streaming world, which borrows it mutably.
    links: &'a RefCell<mercs2_core::RuntimePhysicalLinks>,
    /// The streaming world: its PhysicsActor rows answer the give's physics notify, its catalog the dock rows,
    /// and its insert runs the RuntimePhysicalLink add listeners.
    stream: Option<&'a RefCell<crate::game_world::StreamingWorld>>,
    /// The deferred delete queue `0x016E9778` ([`GameScriptHost::delete_queue`]).
    delete_queue: &'a RefCell<mercs2_core::delete_queue::DeleteQueue>,
    /// The fire path's hand-offs already reported ([`GameScriptHost::loadout_fire_reported`]).
    fire_reported: &'a RefCell<std::collections::BTreeSet<u32>>,
}

impl ScriptLoadout<'_> {
    /// `f` over the fire path's rows and host (the weapon's RuntimeWeapon rows by key, the engine's fire host): the weapon
    /// events it posts go to the weapon event queue.
    fn with_fire<R>(&mut self, world: &World, f: impl FnOnce(&mut crate::onfoot::EcsMapperWeapons<'_>) -> Result<R, String>) -> Result<R, String> {
        let (actors, infinite, linked) = crate::round_host::fire_snapshots(world, &self.guids.borrow());
        let players = self.players.roster.iter().filter(|p| p.viewport != -1).count() as u32;
        let (mut posted, mut camera) = (Vec::new(), Vec::new());
        // The release and the refill start no effect and read no drawn bit: both are the shot's (`0x0051EB80`).
        let (nothing_drawn, mut no_effects) = (std::collections::BTreeSet::new(), Vec::new());
        let out = {
            let mut fire = crate::round_host::EngineFireHost {
                guids: self.guids,
                stream: self.stream,
                templates: None,
                actors: &actors,
                infinite: &infinite,
                linked: &linked,
                players,
                events: &mut posted,
                camera: &mut camera,
                reported: self.fire_reported,
                drawn: &nothing_drawn,
                fx: &mut no_effects,
                eye: None,
            };
            let mut rows = crate::onfoot::EcsMapperWeapons { world, guids: self.guids, host: &mut fire, reported: &mut std::collections::BTreeSet::new() };
            f(&mut rows)
        };
        for record in posted {
            if self.events.post(record) == mercs2_core::broadcast::Posted::Full && !*self.full_logged {
                *self.full_logged = true;
                println!("[weapon] event queue 0x01271990 full (0x400 records): dropped {record:08X?}");
            }
        }
        if !camera.is_empty() {
            println!("[unported] 0x004BDC60 fire path: {} camera message(s), the camera ring is not the loadout's: dropped", camera.len());
        }
        out
    }
    /// `FUN_0051DFA0(weapon, [0xDFDB5C] = -1.0, 0)`: [`mercs2_combat::firing::trigger_release`] over the weapon's rows.
    fn release_trigger(&mut self, world: &World, key: u32) -> Result<(), String> {
        self.with_fire(world, |rows| {
            crate::onfoot::on_records(rows, key, |r, h| mercs2_combat::firing::trigger_release(r, key, mercs2_combat::firing::RELEASE_AIM, false, h)).map(|_| ())
        })
    }
    fn guids(&self) -> Result<std::cell::Ref<'_, GuidMap>, String> {
        self.guids.try_borrow().map_err(|_| "the GuidMap is borrowed mutably during a loadout call".to_string())
    }
    fn links(&self) -> Result<std::cell::Ref<'_, mercs2_core::RuntimePhysicalLinks>, String> {
        self.links.try_borrow().map_err(|_| "the RuntimePhysicalLink relation 0xDF9110 is borrowed during a loadout call".to_string())
    }
}

impl mercs2_combat::inventory::OwnerHost for ScriptLoadout<'_> {
    fn player_of(&self, character: u32) -> Result<u32, String> {
        players_relation_owner(self.players, character)
    }
    fn link_parent(&self, key: u32) -> Result<u32, String> {
        Ok(self.links()?.owner_of(key).unwrap_or(0))
    }
}

impl mercs2_combat::inventory::LoadoutHost for ScriptLoadout<'_> {
    fn key_of(&self, e: Entity) -> Result<u32, String> {
        self.guids()?.key_of(e).ok_or_else(|| format!("the loadout's {e:?} has no key"))
    }
    /// The mounted-weapon gate (`0x52841C..0x528465`): the weapon in use's RuntimeWeapon row; none, `+0x26 & 3`, or
    /// `+0x32 & 1` clear answer false; `+0x26 & 0x10` releases the trigger (`FUN_0051DFA0`); then `+0x32 &= !0x10`, true.
    fn leave_mounted_weapon(&mut self, world: &World, mounted: Entity) -> Result<bool, String> {
        use mercs2_combat::components::RuntimeWeapon;
        let (flags, state) = match world.get::<&RuntimeWeapon>(mounted) {
            Ok(rw) => (rw.flags, rw.state),
            Err(_) => return Ok(false),
        };
        if flags & 3 != 0 || state & 1 == 0 {
            return Ok(false);
        }
        if flags & 0x10 != 0 {
            let key = self.key_of(mounted)?;
            self.release_trigger(world, key)?;
        }
        if let Ok(mut rw) = world.get::<&mut RuntimeWeapon>(mounted) {
            rw.state &= !0x10;
        }
        Ok(true)
    }
    /// `FUN_00520DB0`: the record `{weapon, hash, 0, character}` by the entities' keys. A full queue
    /// (0x520DDF) drops the record, as retail does; the first drop is logged.
    fn weapon_event(&mut self, weapon: Entity, hash: u32, character: Entity) -> Result<(), String> {
        let key = |e: Entity| self.guids()?.key_of(e).ok_or_else(|| format!("FUN_00520DB0: the weapon event 0x{hash:08X}'s {e:?} has no key"));
        let rec = [key(weapon)?, hash, 0, key(character)?];
        if self.events.post(rec) == mercs2_core::broadcast::Posted::Full && !*self.full_logged {
            *self.full_logged = true;
            println!("[weapon] event queue 0x01271990 full (0x400 records): dropped {rec:08X?}");
        }
        Ok(())
    }
    /// `0x5274A5`: the weapon's PhysicsActor taken out of the Havok world, which the streaming world holds
    /// ([`crate::game_world::StreamingWorld::physics_actor_given`]).
    fn physics_notify(&mut self, weapon: Entity) -> Result<(), String> {
        let key = self.key_of(weapon)?;
        let stream = self
            .stream
            .ok_or_else(|| format!("0x5274A5: FUN_00432740(0x{key:08X}) reads the PhysicsActor rows, which the streaming world holds, and none is attached"))?;
        let mut stream = stream
            .try_borrow_mut()
            .map_err(|_| format!("0x5274A5: FUN_00432740(0x{key:08X}): the streaming world is borrowed during the give"))?;
        stream.physics_actor_given(key)
    }
    /// The streaming world's catalog ([`crate::game_world::StreamingWorld::equipment_docks`]).
    fn equipment_docks(&self, weapon: Entity) -> Result<Vec<mercs2_combat::stats::EquipmentDock>, String> {
        let key = self.key_of(weapon)?;
        let stream = self
            .stream
            .ok_or_else(|| format!("FUN_00526C70(0x{key:08X}): the EquipmentDock rows are the streaming world's, and none is attached"))?;
        let stream = stream
            .try_borrow()
            .map_err(|_| format!("FUN_00526C70(0x{key:08X}): the streaming world is borrowed during the attach"))?;
        stream.equipment_docks(key)
    }
    fn link_hardpoints(&self, character: Entity) -> Result<Vec<u32>, String> {
        let key = self.key_of(character)?;
        Ok(self.links()?.records_under(key).into_iter().map(|r| r.hardpoint).collect())
    }
    /// `0x688770` → `0x02467440` on the character's model instance
    /// ([`crate::game_world::StreamingWorld::instance_hardpoint_local`], `HardpointLookup::FindTransforms`).
    fn character_has_hardpoint(&mut self, character: Entity, hardpoint: u32) -> Result<bool, String> {
        let key = self.key_of(character)?;
        let stream = self.stream.ok_or_else(|| format!("0x00526EAB: 0x688770(0x{hardpoint:08X}) reads 0x{key:08X}'s model instance, which the streaming world holds, and none is attached"))?;
        let mut stream = stream.try_borrow_mut().map_err(|_| format!("0x00526EAB: 0x688770(0x{hardpoint:08X}) on 0x{key:08X}: the streaming world is borrowed during the dock pick"))?;
        Ok(stream.instance_hardpoint_local(crate::game_world::HardpointLookup::FindTransforms, key, hardpoint)?.is_some())
    }
    /// `0x688720` → `0x004C0E30` → `0x02467440` on the weapon's model instance, then the record frame of its
    /// matrix ([`crate::game_world::hardpoint_record_frame`]).
    fn weapon_hardpoint_frame(&mut self, weapon: Entity, hardpoint: u32) -> Result<Option<mercs2_combat::inventory::HardpointFrame>, String> {
        let key = self.key_of(weapon)?;
        let stream = self.stream.ok_or_else(|| format!("0x005270EA: 0x688720(0x{hardpoint:08X}) reads 0x{key:08X}'s model instance, which the streaming world holds, and none is attached"))?;
        let mut stream = stream.try_borrow_mut().map_err(|_| format!("0x005270EA: 0x688720(0x{hardpoint:08X}) on 0x{key:08X}: the streaming world is borrowed during the attach"))?;
        Ok(stream.instance_hardpoint_local(crate::game_world::HardpointLookup::FindTransforms, key, hardpoint)?.map(|m| crate::game_world::hardpoint_record_frame(&m)))
    }
    /// The streaming world's insert, which runs the add listeners on a new row
    /// ([`crate::game_world::StreamingWorld::physical_link_insert`]).
    fn link_insert(&mut self, character: Entity, weapon: Entity, record: mercs2_core::LinkRecord) -> Result<(), String> {
        let (owner, child) = (self.key_of(character)?, self.key_of(weapon)?);
        let stream = self
            .stream
            .ok_or_else(|| format!("0x005271ED: FUN_00649180(0xDF9110, 0x{owner:08X}, 0x{child:08X}) runs the add listeners, which need the streaming world, and none is attached"))?;
        let mut stream = stream
            .try_borrow_mut()
            .map_err(|_| format!("0x005271ED: FUN_00649180(0xDF9110, 0x{owner:08X}, 0x{child:08X}): the streaming world is borrowed during the attach"))?;
        stream.physical_link_insert(owner, child, child, record)
    }
    /// `FUN_00649C60` (`0x00527203`): the record's `+0x34` ([`mercs2_core::RuntimeSceneObject::render_object`]); 0 for
    /// a key without a record (`0x00649CA5`; run on the new-game capture, `handoff/parity/ws-weapons36/explore_slots.txt`),
    /// which the attach takes as no render object (`0x0052720A`).
    fn render_object(&self, weapon: Entity) -> Result<Option<u32>, String> {
        let key = self.key_of(weapon)?;
        Ok(self.guids()?.runtime_scene(key).map(|r| r.render_object).filter(|&o| o != 0))
    }
    /// `or word [render_object + 0x10], 1` (`0x0052721E`) on the node the record's `+0x34` names
    /// ([`mercs2_core::RenderNode::flags`]).
    fn mark_render_object(&mut self, render_object: u32) -> Result<(), String> {
        let mut guids = self.guids.try_borrow_mut().map_err(|_| format!("0x0052721E: the render object 0x{render_object:08X}'s +0x10: the GuidMap is borrowed"))?;
        let node = guids.render_node_mut(render_object).ok_or_else(|| format!("0x0052721E: the render object 0x{render_object:08X} names no render node"))?;
        node.flags |= 1;
        Ok(())
    }
    fn pick_weapon(&mut self, character: Entity, a: u32, b: u32, c: Option<Entity>) -> Result<Option<Entity>, String> {
        Err(format!("FUN_00526F30({character:?}; {a}, {b}, {c:?}) (VM slot 0x245F860) is not ported"))
    }
    /// `FUN_00527670(character, weapon)` (`0x527B29` in `FUN_00527A90`): the weapons stream's holster, not ported. It
    /// reports one line and returns as a holster that did nothing would: the weapon stays equipped until the select's
    /// own `+0x00` write (`0x527B42`).
    fn holster(&mut self, character: Entity, weapon: Entity) -> Result<(), String> {
        let (c, w) = (self.key_of(character)?, self.key_of(weapon)?);
        eprintln!("[inventory] LOG: FUN_00527670 holster (weapons stream, not ported) of 0x{w:08X} by 0x{c:08X} at 0x527B29: nothing holstered");
        Ok(())
    }
    fn can_stow(&mut self, character: Entity, weapon: Entity) -> Result<bool, String> {
        Err(format!("FUN_00527230({weapon:?}; {character:?}) (VM slot 0x245E3E0) is not ported"))
    }
    fn detonator_link(&mut self, weapon: Option<Entity>) -> Result<bool, String> {
        Err(format!("the relation 0xDF8108 record (0xCAF30DA8, {weapon:?}) at 0x527D80 is not ported"))
    }
    /// `FUN_0051DFA0(mounted, [0xDFDB5C] = -1.0, 0)` at `0x5BF374`..`0x5BF38D`: TriggerRelease, the port's
    /// [`mercs2_combat::firing::trigger_release`], over the weapon's RuntimeWeapon (and RWP) row and its owner's
    /// RuntimeInventory through [`crate::onfoot::on_records`], with the engine's fire host. The exe drops the boolean
    /// (`add esp,0xC` at `0x5BF38D`), so the answer is not read. A weapon with no RuntimeWeapon row: its release finds no
    /// row (`0x0051DFC1`), and [`crate::onfoot::on_records`] answers `None`. `templates` is `None`: the release reads no
    /// DamageKey row (`damage_key` is the spawn path's), and `trigger_release` reaches only `post_owner` and
    /// `post_weapon_event`.
    fn dismount(&mut self, world: &mut World, mounted: Entity) -> Result<(), String> {
        let key = self.key_of(mounted)?;
        self.release_trigger(world, key)
    }
    /// `FUN_00519C50` and the VM prelude before it (`0x0061A954..0x0061A977`): the weapons stream's weapon-event
    /// dispatch, not ported. One line naming it and its inputs; the detach goes on as after a dispatch that did nothing.
    fn weapon_reaction(&mut self, hash: u32, character: Entity, weapon: Entity) -> Result<(), String> {
        let (c, w) = (self.key_of(character)?, self.key_of(weapon)?);
        eprintln!(
            "[inventory] LOG: FUN_00519C50 at 0x0061A977 (weapons stream, not ported; with its VM prelude 0x01A53CE0 / 0x0245785D): eax 0x{hash:08X}, (0x{c:08X}, 0, 0x{w:08X}, 0): nothing dispatched"
        );
        Ok(())
    }
    /// `0x006445C0` on `0xDF9110` through the streaming world ([`crate::game_world::StreamingWorld::physical_link_erase`]).
    fn link_erase(&mut self, character: Entity, weapon: Entity) -> Result<(), String> {
        let (owner, child) = (self.key_of(character)?, self.key_of(weapon)?);
        let stream = self
            .stream
            .ok_or_else(|| format!("0x00527424: 0x006445C0(0xDF9110, 0x{owner:08X}, 0x{child:08X}) runs the remove listener, which needs the streaming world, and none is attached"))?;
        let mut stream = stream
            .try_borrow_mut()
            .map_err(|_| format!("0x00527424: 0x006445C0(0xDF9110, 0x{owner:08X}, 0x{child:08X}): the streaming world is borrowed"))?;
        stream.physical_link_erase(owner, child)
    }
    /// `FUN_004F30D0` with `{weapon, 0}` ([`mercs2_core::delete_queue::DeleteQueue::push`]).
    fn queue_delete(&mut self, weapon: Entity) -> Result<(), String> {
        let guid = self.key_of(weapon)?;
        let mut queue = self.delete_queue.try_borrow_mut().map_err(|_| format!("FUN_004F30D0 (0x{guid:08X}): the delete queue 0x016E9778 is borrowed"))?;
        queue.push(mercs2_core::delete_queue::DeleteRecord { guid, bytes: [0; 4] });
        Ok(())
    }
}

impl mercs2_combat::inventory::DropHost for ScriptLoadout<'_> {
    /// `0x528289..0x5282FB` through the streaming world ([`crate::game_world::StreamingWorld::physics_actor_dropped`]): the
    /// weapon's transform is `GetTransform` `0x665AF0`'s. The holder's live ragdoll (`0x5282A4`: `FUN_004336D0` with its
    /// object, the weapon's bodies against the ragdoll's) is not ported and is said once.
    fn physics_dropped(&mut self, world: &World, holder: Entity, weapon: Entity, velocity: [f32; 3]) -> Result<(), String> {
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let key = mercs2_combat::inventory::LoadoutHost::key_of(&*self, weapon)?;
        let stream = self
            .stream
            .ok_or_else(|| format!("0x528289: FUN_00432740(0x{key:08X}) reads the PhysicsActor rows, which the streaming world holds, and none is attached"))?;
        let mut stream = stream.try_borrow_mut().map_err(|_| format!("0x528289: FUN_00432740(0x{key:08X}): the streaming world is borrowed during the drop"))?;
        if world.get::<&crate::ragdoll::Ragdolled>(holder).is_ok() && !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x005282A4 the dropped weapon 0x{key:08X} of a man with a live ragdoll: FUN_004336D0 (the weapon's bodies against the ragdoll's) is not run");
        }
        let (pos, quat) = stream.get_transform(key)?;
        stream.physics_actor_dropped(key, pos, quat, velocity)?;
        Ok(())
    }
    /// `SceneObject` `+0x1A |= 2` (`0x528325`): the port's SceneObject row holds no `+0x1A`; said once.
    fn scene_object_dropped(&mut self, weapon: Entity) -> Result<(), String> {
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x00528325 SceneObject (0x017C02D8) +0x1A |= 2 on the dropped weapon {weapon:?}: the port's SceneObject row holds no +0x1A (its reader is not read)");
        }
        Ok(())
    }
    /// `and word [render_object + 0x10], 0xFFFE` (`0x528359`).
    fn unmark_render_object(&mut self, render_object: u32) -> Result<(), String> {
        let mut guids = self.guids.try_borrow_mut().map_err(|_| format!("0x00528359: the render object 0x{render_object:08X}'s +0x10: the GuidMap is borrowed"))?;
        let node = guids.render_node_mut(render_object).ok_or_else(|| format!("0x00528359: the render object 0x{render_object:08X} names no render node"))?;
        node.flags &= !1;
        Ok(())
    }
    /// `[0x0198E180] |= 1` (`0x528347`): the latch's reader is not read; said once.
    fn primary_dropped_latch(&mut self) -> Result<(), String> {
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x00528347 [0x0198E180] |= 1 (a primary was dropped): the port holds no such word and its reader is not read");
        }
        Ok(())
    }
    /// The `Ai` row `0x017BD1C8` of the character ([`crate::game_world::StreamingWorld::has_ai_record`]).
    fn has_ai_record(&self, character: Entity) -> Result<bool, String> {
        let key = mercs2_combat::inventory::LoadoutHost::key_of(&*self, character)?;
        let stream = self.stream.ok_or_else(|| format!("0x528373: the Ai row of 0x{key:08X} is the streaming world's, and none is attached"))?;
        let stream = stream.try_borrow().map_err(|_| format!("0x528373: the Ai row of 0x{key:08X}: the streaming world is borrowed during the drop"))?;
        Ok(stream.has_ai_record(key))
    }
    /// `WeaponProjectileBase` `+0x1E` of the weapon ([`crate::game_world::StreamingWorld::weapon_projectile_base_row`]).
    fn max_ammo_reserve(&self, weapon: Entity) -> Result<Option<i16>, String> {
        let key = mercs2_combat::inventory::LoadoutHost::key_of(&*self, weapon)?;
        let stream = self.stream.ok_or_else(|| format!("0x528379: the WeaponProjectileBase row of 0x{key:08X} is the streaming world's, and none is attached"))?;
        let stream = stream.try_borrow().map_err(|_| format!("0x528379: the WeaponProjectileBase row of 0x{key:08X}: the streaming world is borrowed during the drop"))?;
        Ok(stream.weapon_projectile_base_row(key)?.map(|b| b.max_ammo_reserve as i16))
    }
}

/// The heading of a rotation in degrees, as `0x823BC0` reads it from a quaternion `(x, y, z, w)`:
/// `atan2(2(xz + yw)/n, 2(z² + w²)/n − 1)` with `n` the squared length, 0 when both terms are 0.
fn yaw_degrees(q: [f32; 4]) -> f32 {
    heading(q) * 57.295_78
}

/// [`yaw_degrees`] in radians, as `0x823BC0` returns it.
fn heading(q: [f32; 4]) -> f32 {
    let [x, y, z, w] = q;
    let s = 2.0 / (x * x + y * y + z * z + w * w);
    let (zs, ws) = (z * s, w * s);
    let side = x * zs + y * ws;
    let ahead = z * zs + w * ws - 1.0;
    if side == 0.0 && ahead == 0.0 {
        return 0.0;
    }
    f64::from(side).atan2(f64::from(ahead)) as f32
}

/// A step of the primary weapon change ([`GameScriptHost::weapon_switch`]).
#[derive(Clone, Copy, Debug)]
pub enum WeaponSwitchStep {
    /// `FUN_00527950` (PrimarySwitch).
    Primary,
    /// `FUN_00527670` (the clip event `stowweaponright`).
    Commit,
    /// `0x52A170` (the clip events `equipweaponright` / `equipweaponleft`).
    FinishEquip,
    /// An action other than the pending equip action begins (`0x51C2B2`).
    ActionBegin(u32),
}

impl GameScriptHost {
    /// The EquipmentLink complete `FUN_00667210` on `holder` with its walk run over the script host's loadout host
    /// ([`mercs2_combat::inventory::equipment_link_complete_with`]): `world` is the caller's borrow of the ECS world.
    pub fn equipment_link_complete(&mut self, world: &mut World, holder: Entity) -> Result<(), String> {
        let (guids, links, players, stream, queue) = (self.guids.clone(), self.links.clone(), self.player.clone(), self.stream.clone(), self.delete_queue.clone());
        let players = players.borrow();
        let mut host = ScriptLoadout {
            guids: &guids,
            events: &mut self.weapon_events,
            full_logged: &mut self.weapon_events_full_logged,
            fire_reported: &self.loadout_fire_reported,
            players: &players,
            links: &links,
            stream: stream.as_deref(),
            delete_queue: &queue,
        };
        mercs2_combat::inventory::equipment_link_complete_with(world, &mut host, holder)
    }

    /// The weapons `Weapon.Reload(guid, true)` asked the reload body for since the last call.
    pub fn take_weapon_reloads(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.weapon_reloads)
    }

    /// One step of the primary weapon change over the script host's loadout host ([`mercs2_combat::switch`]); `world` is
    /// the caller's borrow of the ECS world. The answer of the step (PrimarySwitch's and the equip's boolean; true for the others).
    pub fn weapon_switch(&mut self, world: &mut World, holder: Entity, step: WeaponSwitchStep, ports: &mut mercs2_combat::switch::SwitchPorts) -> Result<bool, String> {
        let (guids, links, players, stream, queue) = (self.guids.clone(), self.links.clone(), self.player.clone(), self.stream.clone(), self.delete_queue.clone());
        let players = players.borrow();
        let mut host = ScriptLoadout {
            guids: &guids,
            events: &mut self.weapon_events,
            full_logged: &mut self.weapon_events_full_logged,
            fire_reported: &self.loadout_fire_reported,
            players: &players,
            links: &links,
            stream: stream.as_deref(),
            delete_queue: &queue,
        };
        match step {
            WeaponSwitchStep::Primary => mercs2_combat::switch::primary_switch(world, &mut host, holder, None, ports),
            WeaponSwitchStep::Commit => mercs2_combat::switch::commit(world, &mut host, holder, None, ports).map(|()| true),
            WeaponSwitchStep::FinishEquip => mercs2_combat::switch::finish_equip(world, &mut host, holder, ports).map(|()| true),
            WeaponSwitchStep::ActionBegin(action) => mercs2_combat::switch::on_action_begin(world, &mut host, holder, action, ports).map(|()| true),
        }
    }

    pub fn new(level: impl Into<String>) -> Self {
        // The local player object and the hero it possesses at construction take the first two
        // runtime keys.
        let guids = Rc::new(RefCell::new(GuidMap::new()));
        let player_key = u64::from(guids.borrow_mut().mint_runtime());
        let hero = u64::from(guids.borrow_mut().mint_runtime());
        // STAND-IN: retail's weapon event queue has these subscribers from load; their readers are not
        // ported, so the port does not subscribe them (listed in the support inventory).
        for (bit, who) in WEAPON_EVENT_SUBSCRIBERS {
            println!("[stand-in] weapon event queue 0x01271990 bit {bit} not subscribed: {who}, not ported");
        }
        let mut weapon_events = WeaponEventQueue::new();
        let sound_channel = weapon_events.subscribe().expect("a new queue has a free channel");
        let ai_channel = weapon_events.subscribe().expect("a new queue has a free channel");
        let mut door_ring = crate::door_ring::DoorRing::new();
        let door_controller_category = door_ring.register().expect("a new ring has a free category");
        let door_sound_category = door_ring.register().expect("a new ring has a free category");
        GameScriptHost {
            by_name: HashMap::new(),
            pad_bits: (0, 0, 0),
            object_names: HashMap::new(),
            spawn_templates: HashMap::new(),
            node_health_rows: Default::default(),
            stream: None,
            level: level.into(),
            world: None, // attached by the loop via `attach_world`; None in standalone tests
            guids,
            hero,
            audio: Rc::new(RefCell::new(AudioEngine::default())),
            sound_assets: None,
            game_rng: Rc::new(RefCell::new(Lcg::game())),
            ai: Rc::new(RefCell::new(crate::ai::AiWorld::new())),
            winches: None,
            ai_states: std::collections::HashMap::new(),
            faction: crate::faction::FactionWorld::with_default_relations(),
            population: Rc::new(RefCell::new(crate::population::PopulationWorld::new())),
            hero_character: String::new(),
            // The single-player boot roster: the slot-0 player record, already possessing the hero, so
            // `Player.GetPrimaryCharacter` resolves during boot. It is not joined: retail's player ctor
            // writes `+0x30 = -1` (`FUN_0069FE20`), and `GetLocalPlayer` (`FUN_005DE0B0`) finds a local
            // player only through `FUN_006CD960`, which skips `+0x30 == -1` — so it answers nil until the
            // join's `Player.BindToLocal` (`mrxplayer.lua:193`).
            player: {
                let mut w = mercs2_player::PlayerWorld::new();
                w.roster.create(0, || player_key);
                mercs2_player::possession::attach_to_character(
                    &mut w.roster,
                    0,
                    hero,
                    mercs2_player::CheatFlags::default(),
                );
                Rc::new(RefCell::new(w))
            },
            human_commands: Vec::new(),
            hijacks: HashMap::new(),
            turrets: HashMap::new(),
            settings: SysSettings::default(),
            object_labels: HashMap::new(),
            ai_unusable: std::collections::HashSet::new(),
            object_filters: mercs2_core::ObjectFilterRegistry::new(),
            links: Rc::new(RefCell::new(mercs2_core::RuntimePhysicalLinks::new())),
            hud: crate::widgets::WidgetTree::new(),
            options: None,
            display_effects: Vec::new(),
            markers: crate::widgets::MarkerSet::new(),
            render: mercs2_core::RenderSettings::new(),
            atmosphere: Rc::new(RefCell::new(crate::atmosphere_regions::AtmosphereRegions::empty())),
            camera_fx: CameraFxState::default(),
            weapons: HashMap::new(),
            weapon_events,
            sound_channel,
            ai_channel,
            sounds: Default::default(),
            engine_readings: HashMap::new(),
            ground_surfaces: HashMap::new(),
            vehicle_engines_wanted: None,
            vehicle_engines: None,
            sound_tables_wanted: [None, None],
            sound_tables: None,
            weapon_events_full_logged: false,
            weapon_reloads: Vec::new(),
            delete_queue: Rc::new(RefCell::new(mercs2_core::delete_queue::DeleteQueue::default())),
            fade_list: Rc::new(RefCell::new(crate::alpha_anim::FadeList::new())),
            kill_queue: Rc::new(RefCell::new(Vec::new())),
            loadout_fire_reported: RefCell::new(std::collections::BTreeSet::new()),
            burning: std::collections::HashSet::new(),
            health: HashMap::new(),
            regions: HashMap::new(),
            region_names: HashMap::new(),
            next_region: 0x5000_0000,
            alarms: std::collections::HashSet::new(),
            alarm_ring: Vec::new(),
            object_script_of: std::collections::HashMap::new(),
            designators: HashMap::new(),
            airstrikes: Vec::new(),
            human_flags: HashMap::new(),
            net: Rc::new(RefCell::new(NetState::default())),
            object_states_sm: HashMap::new(),
            emitters: HashMap::new(),
            report: None,
            human_seats: HashMap::new(),
            lua_log_lines: 0,
            world_load_complete: false,
            world_layers_loaded: false,
            sound_cmds: Vec::new(),
            net_events: Vec::new(),
            loading_screen: None,
            play_state: None,
            paused: false,
            pda_state_left: false,
            menu_key_frames: 0,
            shell_state: false,
            unloading: Unloading::default(),
            reset_singleton_done: false,
            device_reset: 0,
            front_end_requested: false,
            skip_mission: String::new(),
            pda_player: None,
            road_graph: mercs2_ai::road_graph::RoadGraph::default(),
            gps_sends: Vec::new(),
            menu_pad_reset: false,
            pause_menu_widget: None,
            profile_widget: None,
            profile_widget_found: false,
            message_box: MessageBox::default(),
            streaming_wait_done: false,
            gui_posts: Vec::new(),
            script_cmds: Vec::new(),
            near_far: Vec::new(),
            camera_poses: [None; CAMERA_OWNERS],
            ground_lent: None,
            havok_lent: None,
            class_lists: None,
            camera_posts: Vec::new(),
            tiny_inits: 0,
            pending_game_states: Vec::new(),
            pending_part_switches: Vec::new(),
            pending_object_animations: Vec::new(),
            unported_parts: std::collections::BTreeSet::new(),
            required_assets: Vec::new(),
            required_level: None,
            finished_shell: false,
            shell_latches: crate::shell::ShellLatches::IMAGE,
            // No save until one is picked: a bare host boots the NEW-GAME branch, like the retail
            // engine with no profile to restore.
            boot_save_state: None,
            save: crate::save_manager::SaveManager::default(),
            pending_seat_events: Vec::new(),
            door_ring,
            door_controller_category,
            door_sound_category,
            pending_link_events: Vec::new(),
            pending_animated_exits: Vec::new(),
            pending_orders_over: Vec::new(),
            damage_flags: std::collections::BTreeMap::new(),
            pending_object_deaths: Vec::new(),
            pending_damage_seen: Vec::new(),
            reticle_casts_reported: RefCell::new(std::collections::BTreeSet::new()),
            reticle_target_reported: std::cell::Cell::new(false),
            reticle_tiers: RefCell::new(HashMap::new()),
        }
    }

    /// Seed the economy from the loaded save (the stockpile's cash pile). Fuel/capacity are set by the
    /// game's Lua during init (support-data/player setup), so they start at 0 and round-trip from there.
    ///
    /// Seeding deliberately goes through the faithful setter, which means it does **not** arm the
    /// autosave — `SetCash` is one of the five profile setters that never OR the dirty flag.
    pub fn set_cash(&mut self, cash: i64) {
        self.player.borrow_mut().profile.set_cash(cash.clamp(i32::MIN as i64, i32::MAX as i64) as i32, false);
    }

    /// The player concern this host owns, for the tick and the engine-side consumers (the camera
    /// teleport queue, the seat/ride control-source seam). A borrow of the cell the streaming world shares.
    pub fn player(&self) -> std::cell::Ref<'_, mercs2_player::PlayerWorld> {
        self.player.borrow()
    }

    /// Mutable [`player`](Self::player).
    pub fn player_mut(&self) -> std::cell::RefMut<'_, mercs2_player::PlayerWorld> {
        self.player.borrow_mut()
    }

    /// `FUN_0051C200` on the new actions `Dead` `0x5B50C577`, `Die` `0x9E33AD21` and `DieAnimatedRagdoll` `0xD87391B3`
    /// (`0x51C7AB..0x51C7D1`): a person who is not in the Players container (`0x538E00`) and whose RuntimeInventory
    /// `+0x00` (the equipped primary) is not 0 drops it with the native `FUN_00528250` ([`mercs2_combat::inventory::drop_native`]).
    /// Answers whether a weapon was dropped.
    pub fn drop_dead_mans_weapon(&mut self, character: u32) -> Result<bool, String> {
        let (Some(world), Some(ch)) = (self.world.clone(), self.entity_of(u64::from(character))) else { return Ok(false) };
        let (guids, links, players, stream, queue) = (self.guids.clone(), self.links.clone(), self.player.clone(), self.stream.clone(), self.delete_queue.clone());
        let players = players.borrow();
        if players_relation_owner(&players, character)? != 0 {
            return Ok(false);
        }
        let mut wd = world.try_borrow_mut().map_err(|_| format!("0x51C7AB: the dead man 0x{character:08X}'s drop: the world is borrowed"))?;
        let Some(weapon) = wd.get::<&mercs2_combat::components::RuntimeInventory>(ch).ok().and_then(|i| i.equipped_primary) else { return Ok(false) };
        let mut host = ScriptLoadout {
            guids: &guids,
            events: &mut self.weapon_events,
            full_logged: &mut self.weapon_events_full_logged,
            fire_reported: &self.loadout_fire_reported,
            players: &players,
            links: &links,
            stream: stream.as_deref(),
            delete_queue: &queue,
        };
        mercs2_combat::inventory::drop_native(&mut wd, &mut host, ch, weapon)
    }

    /// Attach the live ECS World the frame loop owns, so this host's `Object.*` bodies resolve against
    /// LIVE entities (position from the entity's `Transform`, not a shadow table). Called once at boot.
    /// Standalone (test) hosts never attach → shadow fallback.
    pub fn attach_world(&mut self, world: Rc<RefCell<World>>) {
        self.world = Some(world);
    }

    /// A winch owner's sound (`0x423AC0` with `{0, owner, 7, 0, -1.0, 0x27DE7135, sound, 0x27DE7135}`, `0x4458A3`,
    /// `0x445908`, `0x44597D`): the message's category 7 is not one the port's sound translator reads. Said once per
    /// sound (Audio's to receive).
    fn note_winch_sound(&mut self, owner: u32, sound: u32) {
        static SAID: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
        if let Ok(mut said) = SAID.lock() {
            if !said.contains(&sound) {
                said.push(sound);
                println!("[unported] 0x00423AC0 the winch's sound 0x{sound:08X} for 0x{owner:08X} (category 7, sound set 0x27DE7135) is not posted: Audio's translator does not read that category");
            }
        }
    }

    /// Says `[unported] <cfunc> <what>` once per cfunc, for a binding whose value no engine system reads or writes.
    fn unported_binding(cfunc: u32, what: &str) {
        static SAID: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
        if let Ok(mut said) = SAID.lock() {
            if !said.contains(&cfunc) {
                said.push(cfunc);
                println!("[unported] 0x{cfunc:08X} {what}");
            }
        }
    }

    /// Attach the winch owners the Havok step keeps (`crate::havok::HavokGame::winches`): the `Object.*Winch*` bindings
    /// read and write them, and their posts fire `Event.ObjectWinched`. A host that never attaches answers as for a
    /// guid without a winch owner.
    pub fn attach_winches(&mut self, winches: Rc<RefCell<mercs2_vehicle::winch::Winches>>) {
        self.winches = Some(winches);
    }

    /// Attach the streaming executor `Pg.Spawn` registers runtime entities in. It must share this
    /// host's [`guids`](Self::guids). The executor must not be borrowed while Lua runs: a `Pg.Spawn`
    /// then is an error.
    /// The executor shares this host's RuntimePhysicalLink relation (`0xDF9110`): its spawn worker adds the
    /// template links there, as `Object.Attach` adds its own. It shares this host's player concern too: its
    /// roster is the Players relation a weapon's pending owner resolves through at the weapon's activation.
    /// It shares this host's `Net` state, which its readers of `[0xDFBD77]` (the Road deactivate, the population) read.
    pub fn attach_stream(&mut self, stream: Rc<RefCell<crate::game_world::StreamingWorld>>) {
        stream.borrow_mut().attach_links(self.links.clone());
        stream.borrow_mut().attach_players(self.player.clone());
        stream.borrow_mut().attach_net(self.net.clone());
        stream.borrow_mut().attach_rng(self.game_rng.clone());
        self.ai.borrow_mut().seed_relations(stream.borrow().relationships().iter().copied());
        self.stream = Some(stream);
    }

    /// Attach the per-class physics-owner lists `Pg.FastCollect*` walks ([`crate::havok::Links::class_lists`]). The
    /// exe's are globals (`0x198D764`…), read from any script.
    pub fn attach_class_lists(&mut self, lists: crate::havok::SharedClassLists) {
        self.class_lists = Some(lists);
    }

    /// The `Net` session state (`[0xDFBD77]` a client, `[0xDFBD74]` enabled), shared with the streaming world.
    pub fn net(&self) -> Rc<RefCell<NetState>> {
        self.net.clone()
    }

    /// The byte `[0x1175D41]` the population tick reads (`0x5025FD`): the `waitforstreaming` enter `0x4B9EB0` sets it
    /// (`0x4B9FDC`, `bl` = 1 from `0x4B9EB5`) and its exit `0x4BA0E0` clears it (`0x4BA10E`, `bl` = 0 from `0x4BA0F3`);
    /// no other instruction of the image stores to it. So it is set while `waitforstreaming` is the current play
    /// state ([`service_play_states`]).
    pub fn streaming_wait(&self) -> bool {
        self.play_state.as_ref().is_some_and(|(state, _, _)| state.eq_ignore_ascii_case("waitforstreaming"))
    }

    /// The streaming executor [`attach_stream`](Self::attach_stream) attached, if any.
    pub fn stream(&self) -> Option<Rc<RefCell<crate::game_world::StreamingWorld>>> {
        self.stream.clone()
    }

    /// The world's entity-key registry, for the streaming executor and the frame loop to share.
    pub fn guids(&self) -> Rc<RefCell<GuidMap>> {
        self.guids.clone()
    }

    /// The deferred delete queue `0x016E9778` the loadout bindings write, for the gameplay bundle's consumer to share.
    pub fn delete_queue(&self) -> Rc<RefCell<mercs2_core::delete_queue::DeleteQueue>> {
        self.delete_queue.clone()
    }

    /// The RtAlphaAnimation list `0x17BFD38` ([`crate::alpha_anim::FadeList`]), shared by the run-out and `Object.FadeOut`
    /// and stepped by the frame.
    pub fn fade_list(&self) -> Rc<RefCell<crate::alpha_anim::FadeList>> {
        self.fade_list.clone()
    }

    /// The kill queue `Object.Kill` writes, for the gameplay bundle's kill pass to share.
    pub fn kill_queue(&self) -> Rc<RefCell<Vec<u32>>> {
        self.kill_queue.clone()
    }

    /// The RuntimePhysicalLink relation `0x00DF9110`, for its other writers and the gameplay frame.
    pub fn physical_links(&self) -> Rc<RefCell<mercs2_core::RuntimePhysicalLinks>> {
        self.links.clone()
    }

    /// The atmosphere regions the scripts drive, for the frame loop to load, tick and draw. Empty
    /// (showing the global default) until their data is loaded into them.
    pub fn atmosphere_regions(&self) -> Rc<RefCell<crate::atmosphere_regions::AtmosphereRegions>> {
        self.atmosphere.clone()
    }

    /// `Graphics.SetShadowBaseDistance`'s value, for the frame loop's light block.
    pub fn shadow_base_distance(&self) -> f32 {
        self.render.graphics.shadow_base_distance
    }

    /// The runtime key of the hero character: possessed by the local player from construction (so
    /// `Player.Get*Character` resolve during the boot), and the object `MrxUtil._TeleportHero`'s
    /// `Object.SetPosition` moves. The loop binds the player entity to it.
    pub fn hero_key(&self) -> u64 {
        self.hero
    }

    /// The entity a GUID resolves to via the registry (None if the key is not realized as an entity).
    fn entity_of(&self, guid: u64) -> Option<Entity> {
        self.guids.borrow().entity_of(u32::try_from(self.resolve_guid(guid)).ok()?)
    }

    /// The reverse of [`entity_of`](Self::entity_of): the GUID an entity is registered under.
    ///
    /// Needed wherever a subsystem answers in entities but Lua speaks GUIDs — `Human.Inventory`'s
    /// getters, most of all, since the values they return get passed straight back into `Object.*`.
    fn guid_of(&self, e: Entity) -> Option<u64> {
        self.guids.borrow().key_of(e).map(u64::from)
    }

    /// Resolve `Player.GetAnyCharacter`'s sentinel to a concrete character.
    ///
    /// `GetAnyCharacter` (`FUN_005DE260`) performs no lookup — it pushes the constant lightuserdata
    /// `0xF0000000` meaning "whichever character", and the **downstream** `Object.*` / `Human.*` calls
    /// are what resolve it. With 223 call sites it is the most-used `Player` binding in the game, so
    /// every guid-keyed path on this host has to go through here or those sites silently address a
    /// non-existent entity.
    ///
    /// Anything that is not the sentinel passes through untouched.
    fn resolve_guid(&self, guid: u64) -> u64 {
        if guid == mercs2_player::ANY_CHARACTER_SENTINEL {
            let c = self.player.borrow().resolve_any_character();
            if c != 0 {
                return c;
            }
        }
        guid
    }

    /// A copy of `guid`'s live `Transform` from the attached World, if the entity has one.
    fn transform_of(&self, guid: u64) -> Option<Transform> {
        let e = self.entity_of(guid)?;
        let world = self.world.as_ref()?.borrow();
        world.get::<&Transform>(e).ok().map(|t| *t)
    }

    /// Mutate `guid`'s live `Transform` in the attached World; returns whether it was applied.
    fn with_transform_mut(&self, guid: u64, f: impl FnOnce(&mut Transform)) -> bool {
        let Some(e) = self.entity_of(guid) else { return false };
        let Some(world_rc) = self.world.as_ref() else { return false };
        let world = world_rc.borrow();
        let Ok(mut t) = world.get::<&mut Transform>(e) else { return false };
        f(&mut t);
        true
    }

    /// A copy of `guid`'s live `Health` component (the SAME component the combat system reads/writes), if
    /// the entity carries one — so Lua `Object.*Health` and combat damage never diverge for live actors.
    fn health_of(&self, guid: u64) -> Option<mercs2_core::Health> {
        let e = self.entity_of(guid)?;
        let world = self.world.as_ref()?.borrow();
        world.get::<&mercs2_core::Health>(e).ok().map(|h| *h)
    }

    /// Mutate `guid`'s live `Health` (the component the combat system reads and writes), writing it back. Returns whether
    /// it was applied: false when the key has no live entity or the entity holds no `Health`. Nothing is made here: the
    /// exe's `Object.SetHealth` (`0x005CBEE0`), `Object.Revive` (`0x005CE170`) and the damage call (`0x005D2BE0`) write only
    /// into a RuntimeHealth row they find, and a key without one is left as it is.
    fn with_health(&self, guid: u64, f: impl FnOnce(&mut mercs2_core::Health)) -> bool {
        let Some(e) = self.entity_of(guid) else { return false };
        let Some(world_rc) = self.world.as_ref() else { return false };
        let mut world = world_rc.borrow_mut();
        let Ok(mut h) = world.get::<&mercs2_core::Health>(e).map(|h| *h) else { return false };
        f(&mut h);
        world.insert_one(e, h).is_ok()
    }

    /// Realize runtime key `key` as ECS entity `e` — the loop calls this when it spawns an object the
    /// script addresses (the hero, a realized `Pg.Spawn`).
    pub fn bind_entity(&self, key: u64, e: Entity) {
        let key = u32::try_from(key).unwrap_or_else(|_| panic!("entity key {key:#x} is not a u32 key"));
        self.guids.borrow_mut().bind(key, e);
    }

    /// `Pg.GetAllLandingZones(nSlot)`: the transit landing pads serving co-op player slot `nSlot`, as
    /// `(zone, guid)` pairs in ascending zone order — the LandingZone rows of the loaded layers.
    ///
    /// The caller must key the Lua table it builds by `zone`, NOT by position. `MrxTransit.Reset`
    /// (`corpus/mercs2-luacd/src/resident/mrxtransit.lua:334-342`) writes `_tLandingZones[nIndex]`
    /// straight from the iteration key of this list, and both `wifhqdata`'s `nLandingZone` fields and
    /// mission scripts (`MrxTransit.SetLocationIsNuked(30, …)`) address zones by absolute number. Retail
    /// vz's set is sparse: `1..8, 12, 15..18, 20..25, 27..30`.
    ///
    /// Empty when no layer with pads is loaded — the honest answer for a world with no pads, and the
    /// reason the shipped `MrxTransit.SaveSingleton` bug (`:367` iterates `_tLandingZones` with none of
    /// the `if not _tLandingZones` guards its siblings at `:138`/`:151` carry) can fire here at all.
    pub fn landing_zones(&self, slot: u32) -> Vec<(u32, u64)> {
        self.guids
            .borrow()
            .landing_zones()
            .into_iter()
            .filter(|(_, s, _)| *s == slot)
            .map(|(zone, _, key)| (zone, u64::from(key)))
            .collect()
    }

    /// Hand the boot the save it is resuming, or `None` for a **new game**. Call before
    /// [`run_boot_flow`] — this is the input the master script branches on, so it decides both the
    /// unlocked-mission set and the hero's start marker. See [`BootSaveState`].
    ///
    /// The save's upgrade and costume bytes become the profile's (`+0x62`/`+0x63`), which the join
    /// hands `MrxPlayer.OnPlayerJoined`; a new game starts them at 0. The hero byte comes from
    /// the hero [`BootFlow::start`] is given.
    pub fn set_boot_save_state(&mut self, save: Option<BootSaveState>) {
        let (upgrade, costume) = save.as_ref().map_or((0, 0), |s| (s.upgrade, s.costume));
        let mut player = self.player.borrow_mut();
        player.profile.upgrade = upgrade;
        player.profile.costume = costume;
        drop(player);
        // The profile manager's load (`0x634196`) marks the save manager; the save is the profile's `+0x470`.
        self.save.profile_loaded = save.is_some();
        self.save.profile_save = save.as_ref().map(|s| s.packed.clone());
        self.boot_save_state = save;
    }

    /// The save this boot is resuming (`None` = new game). Read by [`run_boot_flow`] to answer
    /// `Pg.LoadGame`.
    pub fn boot_save_state(&self) -> Option<&BootSaveState> {
        self.boot_save_state.as_ref()
    }

    /// The riders `Vehicle.Exit(vehicle, rider, false)` asked to leave by the animated exit since the last call.
    pub fn take_animated_exits(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.pending_animated_exits)
    }

    /// The immediate exit `0x53AD30` of `rider` ([`EngineHost::vehicle_exit`]).
    pub fn exit_now(&mut self, rider: u32) -> bool {
        <Self as EngineHost>::vehicle_exit(self, u64::from(rider))
    }

    /// `[0x1175B38]`, the mission to skip to.
    fn skip_mission(&self) -> &str {
        &self.skip_mission
    }

    /// Whether the play session has entered the `shell` state since the last call: the unloading's end
    /// (`0x4BBEA5`), after which the front end takes over.
    pub fn take_front_end_request(&mut self) -> bool {
        std::mem::take(&mut self.front_end_requested)
    }

    /// `0x538E50` with `al` = 1, the retry's revive in `Pg.LoadGame`: the flag byte `+0x5550` (a server) of the object
    /// `[0x1176164]`, then each joined player's character is revived at full health by `0x6C7620`, then `+0x5552` = 0.
    pub fn retry_revive(&mut self) {
        println!("[unported] 0x00538E5A retry revive: [[0x1176164]+0x5550] = 1 and +0x5552 = 0 (owner: network)");
        let characters: Vec<u64> = self.player_mut().roster.iter().filter(|p| p.is_joined() && p.character != 0).map(|p| p.character).collect();
        for character in characters {
            self.revive_full(character);
        }
    }

    /// `0x6C7620(eax = guid)`: the RuntimeHealth row's current health = its max (0 below 0); the SceneObject row's dead
    /// latch `+0x1A` bit 0 cleared; with a HumanStateMachine row, `{guid, 0x65D4B5AE, 0}` into the AI message ring
    /// (`0x423D10`). Object.Revive's body (`0x5CE170`) at full health.
    fn revive_full(&mut self, guid: u64) {
        if !self.with_live_health(guid, |h| h.cur = h.max.max(0.0)) {
            if let Some(e) = self.health.get_mut(&guid) {
                e.0 = e.1.max(0.0);
            }
        }
        println!("[unported] 0x006C7657 revive 0x{guid:08X}: SceneObject (0x017C02D8) +0x1A &= ~1, the dead latch; the port's SceneObject row holds no writer of it");
        let guid = self.resolve_guid(guid);
        self.human_commands.push(HumanCommand::Action { guid, event: crate::spawn::HSM_EVENT_4B2DE0 });
    }

    /// Mutate `guid`'s live `Health` when its entity carries one; false when it has none.
    fn with_live_health(&self, guid: u64, f: impl FnOnce(&mut mercs2_core::Health)) -> bool {
        let Some(e) = self.entity_of(guid) else { return false };
        let Some(world_rc) = self.world.as_ref() else { return false };
        let world = world_rc.borrow_mut();
        let Ok(mut h) = world.get::<&mut mercs2_core::Health>(e) else { return false };
        f(&mut h);
        true
    }

    /// `0x5A4440`, the reset a loaded save runs before its `LoadSingleton`: each joined player's character
    /// leaves its seat at once (`0x53AD30(+0x20, 1)`), and a player in survival mode (`+0x180`) leaves it
    /// (`+0x180 = 0`, `+0x198 = 1`).
    pub fn load_reset(&mut self) {
        println!("[unported] 0x005A444F load reset: 0x58EF80 on [0x1175E54], [0xED27D0] and [0xED27C4] to 0, 0x4D7420 (the tables at 0x16D16FC), 0x4DC700 ([0x11766B8..0x11766D5]), 0x4BBFC0 (the RuntimeProjectile rows of 0x17BED48 and, by 0x4B6580/0x4B6730, the RtAlphaAnimation fades of 0x17BFD38), 0x4A4020 (the records of [0x1175A30]), 0x70F290 (the five camera owners of [0x11761B0]) (owners unassigned)");
        let characters: Vec<(u64, u64)> = self.player_mut().roster.iter().filter(|p| p.is_joined()).map(|p| (p.guid, p.character)).collect();
        for (player, character) in characters {
            if let Ok(rider) = u32::try_from(character) {
                self.exit_now(rider);
            }
            let left = self.player_mut().roster.by_guid_mut(player).is_some_and(|p| {
                let on = p.survival.enabled;
                if on {
                    p.survival.enabled = false;
                    p.survival.secondary = true;
                }
                on
            });
            if left {
                println!("[unported] 0x005A44EB load reset: the camera [[0xE7ADFC]+0x104]+0x190 takes the player's +0x190 at +0x34 (owner: camera)");
            }
        }
        println!("[unported] 0x005A44FF load reset: 0x531360 (slot 0x28F9000) and [0x1175A10] vtable +0x24 (owners unassigned)");
    }

    /// The link events the host's entrance enters posted since the last call.
    pub fn take_link_events(&mut self) -> Vec<crate::subscriber_queue::LinkEvent> {
        std::mem::take(&mut self.pending_link_events)
    }

    /// The door command post `FUN_004E57D0`: the record `{type, entity, door name, 0}` goes on the door ring.
    pub fn post_door(&mut self, msg: mercs2_anim::bone_controllers::DoorMessage) {
        self.door_ring.post(msg);
    }

    /// The door controllers' drain of the door ring (`0x693EC0` per record): the open (0) and close (1) records, which
    /// the caller delivers to the entity's door controllers.
    pub fn take_door_commands(&mut self) -> Vec<mercs2_anim::bone_controllers::DoorMessage> {
        use mercs2_anim::bone_controllers::door_message;
        let category = self.door_controller_category;
        self.door_ring.drain(category).into_iter().filter(|m| m.kind <= door_message::CLOSE).collect()
    }

    /// The `Object` animation calls made since the last drain, for
    /// [`crate::game_world::StreamingWorld::object_animations`].
    pub fn take_object_animations(&mut self) -> Vec<mercs2_script::bindings::ObjectAnimation> {
        std::mem::take(&mut self.pending_object_animations)
    }

    /// Drain the seat transitions queued by `Vehicle.Enter`/`Vehicle.Exit`:
    /// `(occupant, vehicle, seat, action)` with `action` ∈ `{"e", "x"}`.
    pub fn take_pending_seat_events(&mut self) -> Vec<(u64, u64, String, &'static str)> {
        std::mem::take(&mut self.pending_seat_events)
    }

    /// `FUN_004D5140`: post a death record `{guid, word4, word8}` to the object-death queue. The queue holds `0x400`
    /// records; a record posted to a full one is dropped (`0x004D516E`, the full test leaves without a write).
    pub fn post_object_death(&mut self, record: [u32; 3]) {
        if self.pending_object_deaths.len() < OBJECT_DEATH_CAPACITY {
            self.pending_object_deaths.push(record);
        }
    }

    /// A damage message the applier took, kept for the HUD's damage reader ([`Self::gui_damage_payload`]); the queue's capacity
    /// bounds it like the object-death queue's.
    pub fn post_damage_seen(&mut self, message: mercs2_combat::damage::DamageMessage) {
        if self.pending_damage_seen.len() < OBJECT_DEATH_CAPACITY {
            self.pending_damage_seen.push(message);
        }
    }

    /// The records one walk of the event manager takes from the object-death queue, at most `max`, in post order.
    pub fn take_pending_object_deaths(&mut self, max: usize) -> Vec<[u32; 3]> {
        let n = max.min(self.pending_object_deaths.len());
        self.pending_object_deaths.drain(..n).collect()
    }

    /// Copy the scripts' damage-flag words onto the entities the damage applier reads: [`Invulnerable`] while the
    /// invincible word is not 0, [`Unkillable`] while the unkillable word is not 0, removed when it is 0 again.
    ///
    /// [`Invulnerable`]: mercs2_combat::damage::Invulnerable
    /// [`Unkillable`]: mercs2_combat::damage::Unkillable
    pub fn sync_damage_flags(&self, world: &mut mercs2_core::World) {
        for (&guid, &[unkillable, invincible]) in &self.damage_flags {
            let Some(e) = self.entity_of(guid) else { continue };
            Self::mark(world, e, unkillable != 0, mercs2_combat::damage::Unkillable);
            Self::mark(world, e, invincible != 0, mercs2_combat::damage::Invulnerable);
        }
    }

    fn mark<C: mercs2_core::hecs::Component>(world: &mut mercs2_core::World, e: Entity, on: bool, marker: C) {
        if on {
            if !world.satisfies::<&C>(e) {
                world.insert_one(e, marker).ok();
            }
        } else if world.satisfies::<&C>(e) {
            world.remove_one::<C>(e).ok();
        }
    }

    /// `FUN_00526450` / `FUN_005263A0`: set or clear `reason`'s bit of `guid`'s word `which` (0 unkillable, 1
    /// invincible); the row is removed when both words are 0. The markers follow at once when the entity is live.
    fn set_damage_flag(&mut self, guid: u64, which: usize, on: bool, reason: Option<&str>) {
        let mask = damage_flag_mask(reason);
        let row = self.damage_flags.entry(guid).or_insert([0, 0]);
        if on {
            row[which] |= mask;
        } else {
            row[which] &= !mask;
        }
        let words = *row;
        if words == [0, 0] {
            self.damage_flags.remove(&guid);
        }
        let (Some(e), Some(world)) = (self.entity_of(guid), self.world.as_ref()) else { return };
        let Ok(mut world) = world.try_borrow_mut() else { return };
        Self::mark(&mut world, e, words[0] != 0, mercs2_combat::damage::Unkillable);
        Self::mark(&mut world, e, words[1] != 0, mercs2_combat::damage::Invulnerable);
    }

    /// `f` on the attached streaming world, whose RiderLink and SeatLink relations are the seats: who sits where is
    /// read there and nowhere else ([`crate::game_world::StreamingWorld::seat_of_rider`]). `None` without a streaming
    /// world (no relation, nobody seated); a streaming world borrowed mutably elsewhere is an error.
    fn seat_view<R>(&self, f: impl FnOnce(&crate::game_world::StreamingWorld) -> R) -> Option<R> {
        let stream = self.stream.as_ref()?;
        let sw = stream.try_borrow().unwrap_or_else(|_| panic!("[riding] a seat read: the streaming world is mutably borrowed"));
        Some(f(&sw))
    }

    /// The port's name of `seat`'s kind ([`crate::game_world::StreamingWorld::seat_code`]); `""` for a seat without
    /// `SeatParameters`, which no type names.
    fn seat_code_in(sw: &crate::game_world::StreamingWorld, seat: u32) -> &'static str {
        sw.seat_code(seat).unwrap_or("")
    }

    /// `0x6CD880`: `guid` is a player's character.
    pub fn is_player(&self, guid: u32) -> bool {
        self.player.borrow().roster.by_character(u64::from(guid)).is_some()
    }

    /// The orders of the AI that are over ([`crate::minds::orders_over`]): their `Callback`s run in the next script update.
    pub fn orders_over(&mut self, over: Vec<(u32, u32, bool)>) {
        self.pending_orders_over.extend(over);
    }

    /// The entrance enter `0x538FE0(rider, entrance)` the seat pump's kind-0 arm reached
    /// ([`crate::game_world::StreamingWorld::entrance_enter`]), with the `ObjectInSeat` events a seat change queues
    /// (as [`GameScriptHost::vehicle_enter`] does). Answers the kind-1 event of a refused enter for the caller to post.
    pub fn entrance_enter(&mut self, rider: u32, entrance: u32, animated: bool) -> Result<Option<crate::subscriber_queue::LinkEvent>, String> {
        let stream = self.stream.clone().ok_or_else(|| "0x538FE0: no streaming world attached: the seats are its RiderLink and SeatLink relations".to_string())?;
        let mut sw = stream.try_borrow_mut().map_err(|_| "0x538FE0: the streaming world is borrowed".to_string())?;
        let old = sw.seat_of_rider(rider).map(|s| (u64::from(sw.seat_vehicle(s)), Self::seat_code_in(&sw, s).to_string(), s));
        let player = self.is_player(rider);
        match sw.entrance_enter(rider, entrance, animated, player)? {
            crate::game_world::EntranceEntered::Refused(event) => Ok(Some(event)),
            crate::game_world::EntranceEntered::NotSeated => Ok(None),
            crate::game_world::EntranceEntered::Seated(seat) => {
                let (veh, code) = (u64::from(sw.seat_vehicle(seat)), Self::seat_code_in(&sw, seat).to_string());
                drop(sw);
                if let Some((old_veh, old_code, old_seat)) = old {
                    if old_seat != seat {
                        self.pending_seat_events.push((u64::from(rider), old_veh, old_code, "x"));
                    }
                }
                self.pending_seat_events.push((u64::from(rider), veh, code, "e"));
                Ok(None)
            }
        }
    }

    /// The seat pump's ring loop `0x53F400` on `messages` ([`crate::game_world::StreamingWorld::rider_ring_event`]), with the
    /// `ObjectInSeat` exit event a leave queues.
    pub fn rider_ring(&mut self, messages: &[[u32; 3]]) -> Result<(), String> {
        let stream = self.stream.clone().ok_or_else(|| "0x53F400: no streaming world attached".to_string())?;
        for m in messages {
            let mut sw = stream.try_borrow_mut().map_err(|_| "0x53F400: the streaming world is borrowed".to_string())?;
            let before = sw.seat_of_rider(m[0]).map(|s| (u64::from(sw.seat_vehicle(s)), Self::seat_code_in(&sw, s).to_string()));
            sw.rider_ring_event(*m)?;
            let left = before.is_some() && sw.take_pending_leave(m[0]);
            drop(sw);
            if let (true, Some((veh, code))) = (left, before) {
                self.pending_seat_events.push((u64::from(m[0]), veh, code, "x"));
            }
        }
        Ok(())
    }

    /// `0x53A9F0`'s animated exit ([`crate::game_world::StreamingWorld::begin_exit`]) for `rider`, at the vehicle's squared
    /// speed `speed_squared`.
    pub fn begin_exit(&mut self, rider: u32, speed_squared: f32) -> Result<crate::game_world::ExitBegun, String> {
        let stream = self.stream.clone().ok_or_else(|| "0x53A9F0: no streaming world attached".to_string())?;
        let mut sw = stream.try_borrow_mut().map_err(|_| "0x53A9F0: the streaming world is borrowed".to_string())?;
        let before = sw.seat_of_rider(rider).map(|s| (u64::from(sw.seat_vehicle(s)), Self::seat_code_in(&sw, s).to_string()));
        let r = sw.begin_exit(rider, speed_squared)?;
        let left = before.is_some() && sw.take_pending_leave(rider);
        drop(sw);
        if let (true, Some((veh, code))) = (left, before) {
            self.pending_seat_events.push((u64::from(rider), veh, code, "x"));
        }
        Ok(r)
    }

    /// Every rider whose vehicle is dead leaves his seat ([`crate::game_world::StreamingWorld::eject_rider`]); answers
    /// `(rider, vehicle)` of each.
    pub fn eject_riders_of_dead_vehicles(&mut self) -> Result<Vec<(u32, u64)>, String> {
        let dead: Vec<(u64, u64, String)> = self.seated().into_iter().filter(|(_, v, _)| !self.object_is_alive(*v)).collect();
        let mut out = Vec::new();
        if dead.is_empty() {
            return Ok(out);
        }
        let stream = self.stream.clone().ok_or_else(|| "eject: no streaming world attached".to_string())?;
        for (rider, vehicle, code) in dead {
            let r = u32::try_from(rider).map_err(|_| format!("eject: rider 0x{rider:X} is not a key"))?;
            stream.try_borrow_mut().map_err(|_| "eject: the streaming world is borrowed".to_string())?.eject_rider(r)?;
            self.pending_seat_events.push((rider, vehicle, code, "x"));
            out.push((r, vehicle));
        }
        Ok(out)
    }

    /// Who is in `vehicle`, as `(rider, seat kind)` pairs, in the seat relations' cursor order
    /// ([`crate::game_world::StreamingWorld::riders_in`]).
    pub fn riders_of(&self, vehicle: u64) -> Vec<(u64, String)> {
        let Ok(vehicle) = u32::try_from(vehicle) else { return Vec::new() };
        self.seat_view(|sw| sw.riders_in(vehicle).into_iter().map(|(r, s)| (u64::from(r), Self::seat_code_in(sw, s).to_string())).collect())
            .unwrap_or_default()
    }

    /// Every rider in a seat of a vehicle, as `(rider, vehicle, seat kind)` in rider order
    /// ([`crate::game_world::StreamingWorld::seated`]): asleep riders in parked vehicles included.
    pub fn seated(&self) -> Vec<(u64, u64, String)> {
        let mut v: Vec<(u64, u64, String)> = self
            .seat_view(|sw| sw.seated().into_iter().map(|(r, v, s)| (u64::from(r), u64::from(v), Self::seat_code_in(sw, s).to_string())).collect())
            .unwrap_or_default();
        v.sort_unstable();
        v
    }

    /// The human commands of the scripts since the last call, in order ([`HumanCommand`]).
    pub fn take_human_commands(&mut self) -> Vec<HumanCommand> {
        std::mem::take(&mut self.human_commands)
    }

    /// What the faces ([`crate::faces`]) read of this host.
    fn face_host(&self) -> crate::faces::Host<'_> {
        crate::faces::Host { world: self.world.as_deref(), guids: &self.guids, assets: self.sound_assets.as_deref() }
    }

    /// The template name a spawned actor was given, for `Object.GetModelName`.
    fn template_of(&self, guid: u64) -> Option<&str> {
        self.spawn_templates.get(&self.resolve_guid(guid)).map(String::as_str)
    }

    fn name_of(&self, guid: u64) -> Option<&str> {
        self.object_names.get(&self.resolve_guid(guid)).map(String::as_str)
    }

    /// A shared handle to the live audio engine, for the game loop to `tick`/`render_tick` each frame
    /// (and for `GameplaySystems` to own the tick side of the same engine the Lua cues into). Consumed
    /// once a `GameScriptHost` is made loop-resident (the persistent-Lua step) so its `Sound.*` cues and
    /// the loop's `gameplay.tick` drive one engine; today the default boot loop owns its own.
    #[allow(dead_code)]
    pub fn audio(&self) -> Rc<RefCell<AudioEngine>> {
        self.audio.clone()
    }

    /// The `NodeHealth` rows of the loaded level's worldentity ([`crate::combat::WeaponTemplates::node_health`]).
    pub fn set_node_health_rows(&mut self, rows: std::collections::BTreeMap<u32, Vec<crate::combat::damage::PartHealth>>) {
        self.node_health_rows = rows;
    }

    /// The RuntimeNodeHealth row the object holds in the ECS (a kill leaves it at 0), else a full one made from its
    /// `NodeHealth` rows, its own or its template's (as `gameplay::part_health` does for a kill).
    fn node_health_row(&self, guid: u64) -> Option<crate::combat::damage::RuntimeNodeHealth> {
        let key = u32::try_from(self.resolve_guid(guid)).ok()?;
        let held = self.entity_of(guid).and_then(|e| {
            let world = self.world.as_ref()?.borrow();
            let row = world.get::<&crate::combat::damage::RuntimeNodeHealth>(e).ok().map(|r| (*r).clone());
            row
        });
        if held.is_some() {
            return held;
        }
        // A deleted object has no record, so no row (a kill's tail `0x524864` frees it): never a full row made anew.
        if !self.object_has_health_record(guid) {
            return None;
        }
        let template = self.guids.borrow().scene(key).map(|s| s.template);
        let rows = self.node_health_rows.get(&key).or_else(|| template.and_then(|t| self.node_health_rows.get(&t)));
        Some(rows.map_or_else(crate::combat::damage::RuntimeNodeHealth::default, |rows| crate::combat::damage::RuntimeNodeHealth::new(rows)))
    }

    /// The game folder the stream files `Sound.OpenStreamFile` names are relative to: the exe's working
    /// directory.
    pub fn set_game_dir(&mut self, dir: std::path::PathBuf) {
        self.audio.borrow_mut().set_game_dir(dir);
    }

    /// Read the sound banks Lua asked for from `assets` from now on.
    pub fn attach_sound_assets(&mut self, assets: Rc<RefCell<crate::asset::AssetSource>>) {
        let base = assets.borrow().base_path().to_string();
        let dir = crate::paths::game_dir_from(&base)
            .unwrap_or_else(|| panic!("the level archive {base} is in no game folder, so stream files have nothing to resolve against"));
        self.set_game_dir(dir);
        self.sound_assets = Some(assets);
    }

    /// `UpdateLoads` (`FUN_00601DD0`): answer the pending bank requests from the level's WAD stack —
    /// each table resolved by `(type, m2(name))` through the mounted archives, the highest-ranked first,
    /// its `data` chunk the table ([`crate::audio::AudioEngine::serve_bank_requests`]). Nothing to read
    /// from before a stack is attached.
    pub fn serve_sound_banks(&mut self) -> Result<(), String> {
        let Some(assets) = self.sound_assets.clone() else { return Ok(()) };
        let mut assets = assets.borrow_mut();
        self.serve_sound_tables(&mut assets)?;
        self.audio.borrow_mut().serve_bank_requests(|ty, hash| {
            let Some(c) = assets.resolve(ty, hash)? else { return Ok(None) };
            mercs2_formats::ucfx::extract_chunk_body(&c, b"data")
                .map(Some)
                .ok_or_else(|| format!("0x{hash:08X} (type 0x{ty:08X}) has no data chunk"))
        })
    }

    /// `Pg.LoadAsset` / `Pg.UnloadAsset` of one of the two tables the sound cue lookup scans, or of the engines' table; any
    /// other asset is not this call's.
    pub fn request_sound_table(&mut self, name: &str, type_name: &str, load: bool) {
        if name.eq_ignore_ascii_case("vehicleengines") && type_name.eq_ignore_ascii_case("animationtable") {
            self.vehicle_engines_wanted = load.then(|| name.to_string());
            self.vehicle_engines = None;
        }
        let Some(slot) = ["sounds", "soundsappendix"].iter().position(|n| name.eq_ignore_ascii_case(n)) else { return };
        if type_name.eq_ignore_ascii_case("animationtable") {
            self.sound_tables_wanted[slot] = load.then(|| name.to_string());
            self.sound_tables = None;
        }
    }

    /// Read the sound tables the scripts asked for.
    fn serve_sound_tables(&mut self, assets: &mut crate::asset::AssetSource) -> Result<(), String> {
        if let Some(name) = self.vehicle_engines_wanted.take() {
            if let Some(body) = assets.resolve(pandemic_hash_m2("animationtable"), pandemic_hash_m2(&name))? {
                self.vehicle_engines = Some(mercs2_formats::vehicle_engines::VehicleEngines::from_container(&body)?);
            }
        }
        if self.sound_tables.is_some() || self.sound_tables_wanted.iter().all(Option::is_none) {
            return Ok(());
        }
        let mut bodies = [None, None];
        for (body, name) in bodies.iter_mut().zip(&self.sound_tables_wanted) {
            if let Some(name) = name {
                *body = assets.resolve(pandemic_hash_m2("animationtable"), pandemic_hash_m2(name))?;
            }
        }
        self.sound_tables = Some(mercs2_formats::sound_table::SoundTables::from_containers(bodies[0].as_deref(), bodies[1].as_deref())?);
        Ok(())
    }

    /// The master sound update's vehicle and event half (`0x005FAA30`): the engines (`0x005FAA76`), the translator over the
    /// weapon event queue and `game`'s link-event queue (`0x005FAADC`), its messages' consumer (`0x005FAAEF`), and the
    /// parameters of the engines' cues (`0x005FAB0A`); see [`crate::sound_events`]. `FUN_004C9740` runs it at `0x004C9B78`,
    /// before the delete queue's consumer. Departure: retail's bank tick precedes the events in the same update; the port's
    /// is in the audio tick that follows, so a bank is asked for in the frame its weapon is readied, not in the next.
    pub fn update_sound_events(&mut self, game: &mut crate::havok::HavokGame, havok: &mercs2_physics::hkp::HavokWorld, dt: f32) -> Result<(), String> {
        use crate::subscriber_queue::LINK_SOUND;
        if let Some(world) = &self.world {
            let stream = self.stream.as_ref().map(|s| s.borrow());
            // The entity's transform, `0x665AF0`.
            let rotation = |guid| stream.as_ref().and_then(|s| s.get_transform(guid).ok()).map(|(_, q)| q);
            self.engine_readings = boat_readings(&world.borrow(), havok, &rotation);
            self.engine_readings.extend(car_readings(&world.borrow(), game, havok, &rotation));
            self.engine_readings.extend(tank_readings(&world.borrow(), game, havok, &rotation));
            self.engine_readings.extend(heli_readings(&world.borrow(), game, havok, &rotation));
        }
        let mut sounds = std::mem::take(&mut self.sounds);
        let (audio, rng) = (self.audio.clone(), self.game_rng.clone());
        // `0x5FAA65`: not while the game's time stands (`[0x1538698]`, the sound player's pause).
        if !audio.borrow().game_paused() {
            sounds.update_engines(dt, &*self, self.vehicle_engines.as_ref(), &audio.borrow());
        }
        let mut rec = [[0u32; 4]];
        while self.weapon_events.consume(self.sound_channel, &mut rec) == 1 {
            sounds.weapon_event(rec[0], &*self, &mut audio.borrow_mut(), &mut rng.borrow_mut());
        }
        // The clip-event queue's records for the translator's bit (5).
        let clips = game.clip_events.take(crate::subscriber_queue::CLIP_SOUND);
        self.ground_surfaces.clear();
        for e in clips.iter().filter(|e| e.a == mercs2_formats::hash::pandemic_hash_m2("sound_surface")) {
            if let Some(at) = self.position_of(u64::from(e.guid)) {
                if let Some(surface) = game.surface_under(havok, mercs2_core::glam::Vec3::from(at))? {
                    self.ground_surfaces.insert(e.guid, surface);
                }
            }
        }
        for e in clips {
            sounds.clip_event(e, &*self);
        }
        // The native drain of the door ring (`0x5FDA10` -> `0x5FEEA0`): the door sounds of the notifications.
        let category = self.door_sound_category;
        for m in self.door_ring.drain(category) {
            if matches!(m.kind, mercs2_anim::bone_controllers::door_message::OPENING | mercs2_anim::bone_controllers::door_message::CLOSED) {
                println!("[doors] the native drain takes type {} of door 0x{:08X} of entity 0x{:08X}; SoundEffect row: {}", m.kind, m.name, m.entity, if crate::sound_events::SoundSource::sound_effect(self, m.entity).is_some() { "yes" } else { "none, no sound is posted" });
            }
            sounds.door_notification(m, &*self);
        }
        // The `SoundEffect` listener's posts of this step (`0x0066DAF0`, `0x0066DC60`). DEPARTURE: the draw `0x0066DB21` is made
        // here and not inside the complete, so its place in the game's random sequence is later in the same step.
        for (object, created) in self.stream.as_ref().map(|s| s.borrow_mut().take_sound_objects()).unwrap_or_default() {
            match created {
                None => sounds.deactivated(object),
                Some(row) if row.creation_probability >= rng.borrow_mut().next_unit() => sounds.created(object, row.sound_set),
                Some(_) => {}
            }
        }
        let seats = game.link_queue.pop(LINK_SOUND, crate::subscriber_queue::LINK_CAPACITY);
        for event in seats.iter().flatten() {
            sounds.seat_event(event, &*self, self.vehicle_engines.as_ref(), &mut audio.borrow_mut());
        }
        sounds.perform(self.sound_tables.as_ref(), &*self, &mut audio.borrow_mut());
        sounds.engine_params(&mut audio.borrow_mut());
        self.sounds = sounds;
        seats.map(|_| ())
    }

    /// Whether `guid` has an `Ai` record: whether he can have an agent at all (`0x58F638`).
    fn thinks(&self, guid: u64) -> bool {
        self.stream().and_then(|s| s.try_borrow().ok().map(|s| s.has_ai_record(guid as u32))).unwrap_or(false)
    }

    /// A shared handle to the AI state the `Ai.*` Lua drives, for the runtime to tick (one `AiWorld`
    /// for both).
    pub fn ai_world(&self) -> Rc<RefCell<crate::ai::AiWorld>> {
        self.ai.clone()
    }

    /// A shared handle to the population the `Ai.TweakAttachedSpawners*` Lua drives, for the runtime to
    /// tick (one `PopulationWorld` for both).
    pub fn population_world(&self) -> Rc<RefCell<crate::population::PopulationWorld>> {
        self.population.clone()
    }

    /// A shared handle to the game's global random state (`DAT_00DFCBAC`, `mercs2_core::random`) —
    /// the one game-wide instance, which every system mirroring a draw from it takes from here.
    pub fn game_rng(&self) -> Rc<RefCell<Lcg>> {
        self.game_rng.clone()
    }

    /// Once a frame, before the audio tick: move every object emitter with its object
    /// (`AudioEngine::update_object_emitters`, `FUN_006034B0` → `FUN_006036C0`). Each object's
    /// position is [`position_of`](Self::position_of)'s; the jitter draws come from the game's
    /// global random state. An object with no live entity is not moved (the engine skips an object
    /// missing from its sound object table). Then the frame's music ([`crate::audio::AudioEngine::update_music`]),
    /// in the order `0x006073C0` runs them.
    pub fn update_sound_emitters(&self, dt: f32) {
        let mut rng = self.game_rng.borrow_mut();
        let mut audio = self.audio.borrow_mut();
        audio.update_object_emitters(dt, &mut rng, |guid| self.position_of(guid).map(Into::into));
        audio.update_music(dt, &mut rng);
    }

    /// Set the hero template for the boot flow, and tag the hero object with its identity label. Named
    /// markers are not passed here — they live in the World + guidmap (the loader entity-izes them),
    /// so `CreatePlayerCharacter(location=<name>)` resolves through `Pg.GetGuidByName` → the live entity.
    pub fn set_boot_context(&mut self, hero_character: impl Into<String>) {
        self.hero_character = hero_character.into();
        // The engine tags the player character object with its identity label (mattias/jennifer/chris) at
        // creation; the game reads it via `MrxUtil.GetCharacterIdentity → Object.HasLabel(uChar, <id>)`
        // (mrxutil.lua:649) throughout the mission/faction/HUD code. Stamp that exact label on the
        // pre-boot hero object ([`hero_key`](Self::hero_key), the construction-time possession) so
        // identity resolves during the window BEFORE `CreatePlayerCharacter` re-possesses onto the spawned
        // hero. The spawned hero itself is tagged in `pg_spawn` (that guid is what
        // `GetCharacterIdentity` actually reads).
        if let Some(label) = hero_identity_label(&self.hero_character) {
            self.object_add_label(self.hero, label);
        }
    }

    /// Where the hero is: the character the local player controls, read the way the scripts read it
    /// (`Object.GetPosition`), or the vehicle it sits in — retail's hero viewer is the vehicle's origin
    /// while seated (the New Game capture's viewer 0 is the opening boat `0x000B378F`'s origin). `None`
    /// before the boot has spawned the hero. The world steps around this viewer while the boot runs, and
    /// the loop starts the player here.
    pub fn hero_position(&self) -> Option<[f32; 3]> {
        let hero = self.local_character()?;
        let at = self.seat_of(hero).map_or(hero, |(vehicle, _)| vehicle);
        self.position_of(at)
    }

    /// Each player's seat (`+0x24`, a SeatLink key, 0 on foot) is the seat its character sits in. The exe's writer of the
    /// field is not read; scene `player/controlled_object` compares what the scripts see of it.
    fn sync_player_seats(&self) {
        let characters: Vec<(u32, u64)> = self.player.borrow().roster.iter().map(|p| (u32::from(p.slot), p.character)).collect();
        for (slot, character) in characters {
            let seat = u32::try_from(character).ok().filter(|&c| c != 0).and_then(|c| self.seat_view(|sw| sw.seat_of_rider(c)).flatten());
            self.player.borrow_mut().set_control_source(slot, seat.map_or(0, u64::from));
        }
    }

    /// The vehicle `rider` sits in and its seat's kind: its RiderLink row's seat and that seat's SeatLink owner
    /// ([`crate::game_world::StreamingWorld::seat_of_rider`], [`crate::game_world::StreamingWorld::seat_vehicle`]).
    pub fn seat_of(&self, rider: u64) -> Option<(u64, &'static str)> {
        let rider = u32::try_from(rider).ok()?;
        self.seat_view(|sw| sw.seat_of_rider(rider).map(|seat| (u64::from(sw.seat_vehicle(seat)), Self::seat_code_in(sw, seat)))).flatten()
    }

    /// Whether `guid` carries a label whose name hashes to `hash` (`pandemic_hash_m2`): the exe's Label
    /// records hold the hash.
    pub fn has_label_hash(&self, guid: u64, hash: u32) -> bool {
        self.object_labels.get(&guid).is_some_and(|s| s.iter().any(|l| pandemic_hash_m2(l) == hash))
    }

    /// The vehicle the hero sits in and its seat's kind (`"d"` drives) ([`Self::seat_of`]).
    pub fn hero_seat(&self) -> Option<(u64, &'static str)> {
        self.seat_of(self.local_character()?)
    }

    /// The `RuntimeHealth` of an object the streaming world has placed but not yet realized as an entity: its
    /// `Health` row (`FUN_006654B0`, [`crate::game_world::StreamingWorld::health_row`]) as full health, which is what
    /// the exe's object holds from its creation (`0x6696A0`'s listener; INFERRED for the not-yet-realized case).
    fn unrealized_health(&self, key: u64) -> Option<(f32, f32)> {
        let row = self.stream()?.try_borrow().ok()?.health_row(u32::try_from(key).ok()?)?;
        Some((row, row))
    }

    /// What the `GuiHealthUpdate` checker (`FUN_005EEAE0`) sees for `owner`, given its last record
    /// `[cur, max, bVehicle]` as bits. The vehicle the owner sits in (relation `0xDF9160`, here
    /// `seats`) is read instead of the owner, with `bVehicle` set even if it has no health record
    /// (`0x5EEB9B`); a source with no health record leaves the record's cur and max as they were
    /// (`0x5EEAE9`). The `RuntimeHealth` container `0x017BEF78` (`+0` max, `+4` cur) is the live
    /// `Health` component, then the shadow `(cur, max)` the `Object.*Health` calls keep for an object
    /// with no entity.
    ///
    /// Not modelled: the flag test that forces the owner's own health while a vehicle is linked
    /// (relation `0xDF8458`, container `0x017BD808`, bit `0x2000`, `0x5EEB2D..0x5EEB6C`) reads as clear.
    pub fn gui_health_observation(&self, owner: u64, record: &[u32]) -> mercs2_script::GuiObservation {
        // The record's `+0x20` is the owner's character (the parse `0x5EE9D0` stores the player record's `+0x20`,
        // `0x5EEA80`), the key of the seat relation `0xDF9160` and of the health lookup (`0x5EEAE9..0x5EEBC5`).
        let character = self.player.borrow().roster.by_guid(owner).map_or(owner, |p| p.character);
        let vehicle = self.seat_of(character).map(|(v, _)| v).filter(|&v| v != 0);
        let source = vehicle.unwrap_or(character);
        let (cur, max) = self
            .health_of(source)
            .map(|h| (h.cur, h.max))
            .or_else(|| self.health.get(&source).copied())
            .or_else(|| self.unrealized_health(source))
            .unwrap_or((f32::from_bits(record[0]), f32::from_bits(record[1])));
        let seen = vec![cur.to_bits(), max.to_bits(), u32::from(vehicle.is_some())];
        mercs2_script::GuiObservation { observed: seen.clone(), stored: seen }
    }

    /// What the `GuiAmmoUpdate` checker (`FUN_005EE1E0`, on-foot path `0x5EE43E..0x5EE6FD`) sees for
    /// `owner`; `None` while the owner sits in a vehicle (the vehicle-weapon branch
    /// `0x5EE255..0x5EE43D` is not ported).
    ///
    /// The weapon's `RuntimeWeapon` row (container `0x17BEC08`), `None` for a guid with no entity or no row.
    fn runtime_weapon(&self, weapon: u64) -> Option<mercs2_combat::components::RuntimeWeapon> {
        let world = self.world.as_ref()?.try_borrow().ok()?;
        world.get::<&mercs2_combat::components::RuntimeWeapon>(self.entity_of(weapon)?).ok().map(|r| *r)
    }

    /// `0x51FA60(weapon, flag)` for the gun and thrown parts: a gun's clip takes `iClipSize` (`+0x1C`, `0x51FAC2`), and with `flag`
    /// 0 its reserve takes the same word (`0x51FACC`); a thrown weapon's reserve takes `WeaponThrown +0x04` (`0x51FC27`).
    fn weapon_refill(&mut self, weapon: u64, flag: u8) {
        let Some(rw) = self.runtime_weapon(weapon) else { return };
        let clip_size = match rw.flags & 3 {
            0 => self.weapon_row(weapon, |s, k| s.weapon_projectile_base_row(k)).map(|b| b.clip_size),
            1 => self.weapon_row(weapon, |s, k| s.weapon_thrown_row(k)).map(|t| t.max_ammo_reserve as u16),
            _ => None,
        };
        let (Some(n), Some(world), Some(e)) = (clip_size, self.world.as_ref(), self.entity_of(weapon)) else { return };
        if let Ok(mut rw) = world.borrow().get::<&mut mercs2_combat::components::RuntimeWeapon>(e) {
            if rw.flags & 3 == 0 {
                rw.clip = n;
                if flag == 0 {
                    rw.reserve = n;
                }
            } else {
                rw.reserve = n;
            }
        }
    }

    /// A template row of the weapon's key from the streaming world; a key it cannot answer for is reported once and
    /// read as having no row.
    fn weapon_row<T>(&self, weapon: u64, read: impl Fn(&crate::game_world::StreamingWorld, u32) -> Result<Option<T>, String>) -> Option<T> {
        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let key = u32::try_from(self.guid_of(self.entity_of(weapon)?)?).ok()?;
        let stream = self.stream()?;
        let found = read(&stream.borrow(), key);
        match found {
            Ok(row) => row,
            Err(why) => {
                if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    eprintln!("[weapon] {why}; the weapon is read as having no row");
                }
                None
            }
        }
    }

    /// The rule is [`crate::gui_ammo::observe`], over the character's `RuntimeInventory` and the weapons'
    /// `RuntimeWeapon` rows (`RuntimeWeapon`, the fire path's) and `WeaponProjectileBase` rows
    /// ([`crate::game_world::StreamingWorld::weapon_projectile_base_row`]). The record's `[clip, reserve, third]`
    /// hold the multiplier times the value, the other four the raw value; the exe compares the raw values to the
    /// record, and `observed` is that.
    ///
    /// Stand-in: `FUN_00526F30`, the SecuROM VM function the exe calls for an empty slot, is unread; it returns the
    /// candidate the exe passes it (the inventory's other slot of the same class), as the equipped checker's does.
    /// `FUN_004F68E0` (VM slot `0x245858C`, called at `0x5EE52F` and `0x5EE650` with the weapon and its values) is
    /// unread and reported once. `[0x00ED3B14] != 0` (the HUD owner) is assumed.
    pub fn gui_ammo_observation(&self, owner: u64) -> mercs2_script::GuiObservation {
        use crate::gui_ammo::{Held, Slots};
        static SLOT_REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        static ROW_REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        static LINKED_REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        // The registration's owner is a player; the checker reads record `+0x24` (`FUN_00648D80(param_1+0x24)`
        // at `0x5EE1F0`..), which is the player's character as the equipped checker's parse caches it. An owner
        // that is no player is read as the character itself.
        let character = self.player.borrow().roster.by_guid(owner).map_or(owner, |p| p.character);
        let seated = self.seat_of(character).is_some();
        let seen = match (self.world.as_ref(), self.entity_of(character)) {
            (Some(world), Some(ch)) => {
                let world = world.borrow();
                let slots = world
                    .get::<&mercs2_combat::components::RuntimeInventory>(ch)
                    .ok()
                    .map(|i| Slots { primary: i.equipped_primary, secondary: i.equipped_secondary, last_primary: i.last_primary, last_secondary: i.last_secondary })
                    .unwrap_or_default();
                let held = |e: Entity| -> Option<Held> {
                    let row = world.get::<&mercs2_combat::components::RuntimeWeapon>(e).ok().map(|r| *r)?;
                    let base = self.guid_of(e).and_then(|key| {
                        let stream = self.stream()?;
                        let found = stream.borrow().weapon_projectile_base_row(u32::try_from(key).ok()?);
                        match found {
                            Ok(b) => b,
                            Err(why) => {
                                if !ROW_REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                                    eprintln!("[gui] GuiAmmoUpdate: {why}; the weapon is read as having no WeaponProjectileBase row");
                                }
                                None
                            }
                        }
                    });
                    Some(Held { row, base })
                };
                if !SLOT_REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    eprintln!(
                        "[unported] 0x00526F30 GuiAmmoUpdate FUN_005EE1E0: FUN_00526F30 (VM slot 0x245F860, empty-slot pick) returns the candidate the exe passes it; FUN_004F68E0 (VM slot 0x245858C, 0x5EE52F / 0x5EE650) is not run"
                    );
                }
                if seated {
                    // The seated pass `0x5EE255..0x5EE43D`: the mounted gun is the inventory's `+0x08`.
                    let gun = world.get::<&mercs2_combat::components::RuntimeInventory>(ch).ok().and_then(|i| i.equipped_vehicle);
                    let gun_held = gun.and_then(held);
                    let links = self.links.borrow();
                    let gun_key = gun.and_then(|g| self.guid_of(g)).and_then(|k| u32::try_from(k).ok());
                    // The walk `0x5EE30C..0x5EE3D6` over the gun's PhysicalLink children: their RuntimeWeapon clips.
                    let linked: Vec<Entity> = gun_key.map(|k| links.attached_under(k).into_iter().filter_map(|c| self.entity_of(u64::from(c))).filter(|&e| world.get::<&mercs2_combat::components::RuntimeWeapon>(e).is_ok()).collect()).unwrap_or_default();
                    let linked_clips: i32 = linked.iter().filter_map(|&e| world.get::<&mercs2_combat::components::RuntimeWeapon>(e).ok().map(|r| i32::from(r.clip))).sum();
                    if !linked.is_empty() && !LINKED_REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        eprintln!("[unported] 0x005EE30C GuiAmmoUpdate (..0x5EE3D6): the gun has PhysicalLink children with a RuntimeWeapon row; their clips are added to the third value as the exe's walk reads them (INFERRED)");
                    }
                    let attached = u32::try_from(character).ok().and_then(|c| links.owner_of(c)).is_some_and(|o| o != 0);
                    crate::gui_ammo::observe_seated(gun_held, linked_clips, attached, slots.secondary.and_then(held), slots.last_primary.and_then(held), 1)
                } else {
                    crate::gui_ammo::observe(&slots, &held, &mut |_kind, _flag, candidate| candidate)
                }
            }
            _ => crate::gui_ammo::Seen { words: [-1; 7], multiplier: 1 },
        };
        let multiplier = seen.multiplier;
        let raw = seen.words;
        let mut stored = raw;
        for v in &mut stored[..3] {
            *v *= multiplier;
        }
        mercs2_script::GuiObservation {
            observed: raw.map(|v| v as u32).to_vec(),
            stored: stored.map(|v| v as u32).to_vec(),
        }
    }

    /// One tick of the `GuiReticleUpdate` checker (`FUN_005EF140`, [`crate::gui_reticle::step`]) for a
    /// registration whose owner is the player `owner`; `record` is that registration's record
    /// ([`mercs2_script::RETICLE_WORDS`] words).
    ///
    /// The registration's parse (`0x5EF000`) ran at `Event.Create` (`mercs2_script::parse_gui_record`):
    /// the record holds the owner and the character the player had then (`+0x24`), where every weapon
    /// lookup reads it.
    ///
    /// What the port feeds the update:
    /// - the player's reticle block: `ReticleState::target` (`+0x11C`), which nothing in the port sets,
    ///   so it is 0 (no object under the reticle: retail's reticle acquisition `FUN_006A2C30` is not
    ///   ported). Relation tier 1 and no `Health` record are what the exe's own bytes give for target 0
    ///   (`FUN_006C0A40` returns the SecuROM slot `[0x245D91C]` = 1 for a null target, both captures).
    ///   A target other than 0 stops with a hard error: its relation (the spliced body of
    ///   `FUN_006C0A40`), `Health`/`RuntimeHealth` records and the part (`player+0x120`, not in the
    ///   port) are unread here;
    /// - seated is `player+0x24 != 0` (the control source) or the character sitting in a vehicle in the
    ///   port's seat map;
    /// - the weapon is the character's vehicle weapon when seated, else its held one. `FUN_00527500` is
    ///   `jmp [0x24590D0]`, whose slot holds `0x00518F40` in both captures: `RuntimeInventory +0x00`
    ///   (primary), else `FUN_00526F30` (unread), which the port takes as `primary_weapon`'s fallback.
    ///   Its `WeaponScatter` row is its template's (`0x5EF6AA`, [`crate::game_world::StreamingWorld::weapon_scatter_row`])
    ///   and its `RuntimeWeaponProjectile` the one its WeaponProjectileBase complete built, when it has one.
    /// The `GuiMinimapUpdate` checker (`0x5EFA50`): the owner's camera (`0x6A38C0`), its position row (`+0x40`, the
    /// focus) and the heading `-atan2(-fx, fz)` of its forward row (`+0x30`; `0` when both terms are zero,
    /// `0x5EFAE9..0x5EFB33`). With no player or no camera the checker posts nothing (`0x5EFB8F`): the record
    /// is handed back. INFERRED: the `+0x40` row is the camera's position and the `+0x30` row its forward.
    pub fn gui_minimap_observation(&self, owner: u64, record: &[u32]) -> mercs2_script::GuiObservation {
        let none = || mercs2_script::GuiObservation { observed: record.to_vec(), stored: record.to_vec() };
        let players = self.player.borrow();
        let Some(player) = players.roster.by_guid(owner) else { return none() };
        let Some(pose) = self.camera_pose_for(player.character) else { return none() };
        let q = mercs2_core::glam::Quat::from_array(pose.quat);
        let fwd = q * mercs2_core::glam::Vec3::Z;
        let angle = if fwd.z == 0.0 && -fwd.x == 0.0 { 0.0 } else { -((-fwd.x).atan2(fwd.z)) };
        let words = vec![pose.pos[0].to_bits(), pose.pos[1].to_bits(), pose.pos[2].to_bits(), angle.to_bits()];
        mercs2_script::GuiObservation { observed: words.clone(), stored: words }
    }

    /// The `GuiVehicleNameUpdate` checker (`0x5F0D70`, queue 4 beside `ObjectInSeat`): the vehicle the owner's character
    /// sits in is what the exe finds through its seat relations (`0x5F0D8E..0x5F0DDF`); a different vehicle posts its
    /// name key (`LocalizedName`, `0x17BD768`) and faction (`Association`), no vehicle after one posts nil
    /// (`0x5F0E05..0x5F0E1F`). Seat changes inside one vehicle do not post (`0x5F0DE2`). INFERRED: the exe reacts to the
    /// seat events (type 3 enter, 6 and 7 leave) and the port reads the seat state each tick, so an owner already seated
    /// when the handler is registered posts on the first tick.
    pub fn gui_vehicle_name_observation(&self, owner: u64) -> mercs2_script::GuiObservation {
        let character = self.player.borrow().roster.by_guid(owner).map_or(owner, |p| p.character);
        let vehicle = self.seat_of(character).map(|(v, _)| v).filter(|&v| v != 0);
        let words = match vehicle.and_then(|v| u32::try_from(v).ok()) {
            Some(v) => {
                let (name, association) = self.seat_view(|sw| (sw.localized_name(v), sw.faction_of(v))).unwrap_or((None, 0));
                // The faction the exe pushes (`0x588350` and the table `0xDF6BBC`, `0x5F0EBE..0x5F0EF1`) is the name hash
                // of the faction's template, the keys of `_tFactionTextures` (mrxguihudvehicledisguise.lua:Init); the
                // capture of the new game holds the opening boat's icon as `HUD_faction_CV`, the Civ hash. The port holds
                // the Association as the template's registry key, so the faction is the template whose key it is. INFERRED:
                // that the two tables of the exe map exactly so; PROVEN only for the boat of the capture.
                let guids = self.guids.borrow();
                let faction = mercs2_faction::factions::FACTION_TEMPLATES
                    .iter()
                    .find(|t| association != 0 && guids.key_by_name_hash(pandemic_hash_m2(t)) == Some(association))
                    .map_or(0, |t| mercs2_faction::factions::faction_guid(t));
                vec![v, name.unwrap_or(0), faction]
            }
            None => vec![0; 3],
        };
        mercs2_script::GuiObservation { observed: words.clone(), stored: words }
    }

    /// The `GuiPlayerReceiveDamage` slot 2 (`0x5F0A60`, queue 0 = the damage queue) and payload (`0x5F0BB0`) for one damage
    /// message and the registration of `owner`. Nothing when the message has no instigator (`+0x18`) or its amount is not above 0
    /// (`0x5F0A6D..0x5F0A8B`), or when it struck neither the owner's character nor the vehicle that character sits in
    /// (`0x5F0A8D..0x5F0ADF`; INFERRED for the vehicle: the exe's extra test of container `0x17BD448` is not read).
    /// The direction is the heading of `(victim.x - instigator.x, _, instigator.z - victim.z)` (`0x5F0B0A..0x5F0B4C`, the
    /// minimap's heading `0x823D00`), or with a position missing the impulse's heading negated plus pi (`0x5F0B6D..0x5F0B81`).
    /// The payload is `(direction * 57.29578, amount)`.
    pub fn gui_damage_payload(&self, owner: u64, m: &mercs2_combat::damage::DamageMessage) -> Option<Vec<mercs2_script::GuiArg>> {
        use mercs2_script::GuiArg;
        let heading = |x: f32, z: f32| -> f32 {
            if z == 0.0 && -x == 0.0 {
                0.0
            } else {
                -((f64::from(-x)).atan2(f64::from(z)) as f32)
            }
        };
        let instigator = m.words_18[0];
        if instigator == 0 || !(0.0 < m.amount) {
            return None;
        }
        let character = self.player.borrow().roster.by_guid(owner).map_or(owner, |p| p.character);
        let vehicle = self.seat_of(character).map(|(v, _)| v).filter(|&v| v != 0);
        let victim = u64::from(m.guid);
        if victim != character && Some(victim) != vehicle {
            return None;
        }
        let direction = match (self.position_of(victim), self.position_of(u64::from(instigator))) {
            (Some(v), Some(a)) => heading(-(a[0] - v[0]), a[2] - v[2]),
            _ => -heading(m.vector_24[0], m.vector_24[2]) + std::f32::consts::PI,
        };
        Some(vec![GuiArg::Num(direction * 57.295_829_772_949_22_f32), GuiArg::Num(m.amount)])
    }

    pub fn gui_reticle_tick(&self, owner: u64, record: &mut Vec<u32>, dt: f32) -> Result<mercs2_script::GuiTick, String> {
        use crate::gui_reticle::{self as reticle, Projectile, TargetHealth, Unported, Weapon};
        use mercs2_script::GuiTick;
        let players = self.player.borrow();
        let player = players.roster.by_guid(owner);
        let character = u64::from(record[1]);
        let seated = player.is_some_and(|p| p.control_source != 0 || self.seat_of(p.character).is_some());
        let facts = player.map(|p| reticle::Player {
            viewport: p.viewport,
            remote: p.remote,
            target: p.reticle.target as u32 as i32,
            part: p.reticle.part,
            seated,
        });
        // A target under the reticle (`+0x11C` above 0, ordinary play). Its tier (`FUN_006C0A40` -> `0x588630`: the relation
        // of the target to the owner's character, `< -33` hostile 0, `> 33` friendly 2, else 1; constants `[0xBEAADC]`,
        // `[0xBEAAD8]`) is taken when the object becomes the target and kept while it stays the target: the original's
        // reticle stayed blue on a friend whose relation `Ai.SetRelation` then set to -100, and red on a hostile one whose
        // relation was set to 100 (scenes hud/reticle_relation, hud/reticle_relation_cases; PROVEN for soldiers with the
        // AI switched off, INFERRED as a cache of `0x6C0A40`'s `0x6C1230` lookup). Its Health `0x17BBF58` row is the
        // object's health (`Whole`); the per-part table `0x6657D0` and the `RuntimeHealth` container of an object the
        // port has no health for are not read: UNPORTED, reported once.
        let (tier, health) = match facts.as_ref().filter(|f| f.viewport != -1 && !f.remote && f.target > 0) {
            Some(f) => {
                let target = f.target as u32;
                let mut tiers = self.reticle_tiers.borrow_mut();
                let tier = match tiers.get(&record[1]) {
                    Some(&(t, tier)) if t == target => tier,
                    _ => {
                        let relation = EngineHost::ai_get_relation(self, u64::from(target), character);
                        let tier = if relation < -33 {
                            0
                        } else if relation > 33 {
                            2
                        } else {
                            1
                        };
                        tiers.insert(record[1], (target, tier));
                        tier
                    }
                };
                let health = match self.health_of(u64::from(target)).map(|h| (h.cur, h.max)).or_else(|| self.health.get(&u64::from(target)).copied()).or_else(|| self.unrealized_health(u64::from(target))) {
                    Some(h) => TargetHealth::Whole { runtime: Some(h) },
                    None => TargetHealth::Absent,
                };
                if !self.reticle_target_reported.replace(true) {
                    println!(
                        "[unported] 0x006657D0 GuiReticleUpdate FUN_005EF140 (0x5EF24A..0x5EF42F): player+0x11C = {:#x} (+0x120 {:#x}): the target's per-part health table (FUN_006657D0, SecuROM VM) is not read: its whole health is passed",
                        f.target, f.part
                    );
                }
                (tier, health)
            }
            None => {
                self.reticle_tiers.borrow_mut().remove(&record[1]);
                (1, TargetHealth::Absent)
            }
        };
        let weapon = match (self.world.as_ref(), self.entity_of(character)) {
            (Some(world), Some(ch)) => {
                let world = world.borrow();
                let held = if seated { mercs2_combat::inventory::vehicle_weapon(&world, ch) } else { mercs2_combat::inventory::primary_weapon(&world, ch) };
                let held = match mercs2_combat::firing::slot_key(held, &|e| self.guids.borrow().key_of(e)) {
                    0 => None,
                    key => held.map(|w| (w, key)),
                };
                match held {
                    None => Weapon::None,
                    Some((w, key)) => {
                        let stream = self.stream().ok_or("GuiReticleUpdate: 0x5EF6AA reads the weapon's WeaponScatter row, and no streaming world is attached")?;
                        let scatter = stream.borrow().weapon_scatter_row(key)?.map(|s| (s.min, s.max));
                        let projectile = world
                            .get::<&mercs2_combat::components::RuntimeWeaponProjectile>(w)
                            .ok()
                            .map(|p| Projectile { flags: p.flags, scatter_cur: p.scatter_cur });
                        Weapon::Held { scatter, projectile }
                    }
                }
            }
            _ => Weapon::None,
        };
        match reticle::step(record, facts.as_ref(), dt, tier, &health, &weapon) {
            Ok(tick) => {
                if tick.vehicle_cast && self.reticle_casts_reported.borrow_mut().insert(record[1]) {
                    println!(
                        "[unported] 0x005EF519 GuiReticleUpdate (..0x5EF6A6): the seated reticle's muzzle cast and screen projection (0x4159B0, 0x6A38A0, 0x46A5D0; no stream assigned) for character 0x{:08X} (player 0x{owner:X}); the record's screen position is left as it was and the tick goes on at 0x5EF6A8",
                        record[1]
                    );
                }
                Ok(if tick.posts { GuiTick::Post } else { GuiTick::Idle })
            }
            Err(Unported::NoScatterRow) => Err("GuiReticleUpdate: FUN_0051DD80 reads a WeaponScatter row the held weapon lacks (0x51DDD8): a fault in retail".to_string()),
        }
    }

    /// One tick of the `GuiWeaponEquippedUpdate` checker (`0x5F00C0`, [`crate::gui_equipped::update`])
    /// for a registration whose record is `record` ([`mercs2_script::EQUIPPED_WORDS`] words; the
    /// character is `record[1]`, cached by the parse at `Event.Create`).
    ///
    /// What the port feeds the update:
    /// - the `RiderLink` relation (`0xDF8458`) is a row with a non-zero entry while the character sits in
    ///   a vehicle in the port's seat map (the ammo producer's test, `hud_read_seam.md`);
    /// - the character's `RuntimeInventory` words, as guids (a weapon whose guid does not fit the exe's
    ///   32-bit record words is a hard error);
    /// - `FUN_00526F30`, the SecuROM VM function the exe calls for an empty slot, is unread: STAND-IN, it
    ///   returns the candidate the exe passes it (the inventory's other slot of the same class), which
    ///   is what the Lua `GetPrimaryWeapon` fallback (`0x005BE9B0`, `+0x0C`) does for the primary.
    pub fn gui_equipped_tick(&self, record: &mut Vec<u32>) -> Result<mercs2_script::GuiTick, String> {
        use mercs2_script::GuiTick;
        let character = u64::from(record[1]);
        let rider = self.seat_of(character).is_some().then_some(true);
        let inventory = match (self.world.as_ref(), self.entity_of(character)) {
            (Some(world), Some(ch)) => {
                let world = world.borrow();
                let inv = world.get::<&mercs2_combat::components::RuntimeInventory>(ch).ok().map(|i| (*i).clone());
                match inv {
                    None => None,
                    Some(i) => {
                        let word = |e: Option<Entity>| -> Result<u32, String> {
                            let Some(e) = e else { return Ok(0) };
                            let guid = self.guid_of(e).ok_or_else(|| format!("GuiWeaponEquippedUpdate: a carried weapon {e:?} has no guid"))?;
                            u32::try_from(guid).map_err(|_| format!("GuiWeaponEquippedUpdate: guid {guid:#x} does not fit the exe's 32-bit record words"))
                        };
                        Some(crate::gui_equipped::Inventory {
                            primary: word(i.equipped_primary)?,
                            secondary: word(i.equipped_secondary)?,
                            vehicle: word(i.equipped_vehicle)?,
                            last_primary: word(i.last_primary)?,
                            last_secondary: word(i.last_secondary)?,
                        })
                    }
                }
            }
            _ => None,
        };
        let posts = crate::gui_equipped::update(record, rider, inventory, &mut |_kind, _flag, candidate| candidate);
        Ok(if posts { GuiTick::Post } else { GuiTick::Idle })
    }

    /// The table the `GuiWeaponEquippedUpdate` handlers are posted (`0x5F01F0`,
    /// [`crate::gui_equipped::push`]) for `owner`'s registration record.
    ///
    /// The `WeaponUI` (container `0x17BCA48`: reticle type, texture, crosshair) and `HomingWeapon` rows of the
    /// weapons in the slots the update changed come from the streaming world
    /// ([`crate::game_world::StreamingWorld::weapon_hud_rows`]); a weapon of 0 (nothing carried) reads none. The
    /// Stinger reticle's size (`0x5F0378..0x5F04C2`) is unread and stops with a hard error.
    pub fn gui_equipped_payload(&self, owner: u64, record: &[u32]) -> Result<Vec<mercs2_script::GuiArg>, String> {
        let flags = record[6];
        let (mut ui, mut homing) = (Vec::new(), Vec::new());
        for (bit, word) in [(1, crate::gui_equipped::W_PRIMARY), (4, crate::gui_equipped::W_SECONDARY)] {
            let weapon = record[word];
            if flags & bit == 0 || weapon == 0 {
                continue;
            }
            let stream = self
                .stream
                .as_ref()
                .ok_or_else(|| format!("GuiWeaponEquippedUpdate: weapon {weapon:#x}'s WeaponUI / HomingWeapon rows are the streaming world's, and none is attached"))?;
            let (u, h) = stream
                .try_borrow()
                .map_err(|_| format!("GuiWeaponEquippedUpdate: weapon {weapon:#x}: the streaming world is borrowed"))?
                .weapon_hud_rows(weapon)
                .map_err(|e| format!("GuiWeaponEquippedUpdate: {e}"))?;
            ui.extend(u.map(|u| (weapon, u)));
            homing.extend(h.map(|h| (weapon, h)));
        }
        let rows = crate::gui_equipped::PushRows { ui, homing, player: self.player.borrow().roster.by_guid(owner).is_some() };
        match crate::gui_equipped::push(record, &rows) {
            Ok(fields) => Ok(vec![mercs2_script::GuiArg::Record(fields)]),
            Err(_) => Err("GuiWeaponEquippedUpdate: the Stinger reticle's size (0x5F0378..0x5F04C2: 0x491040, 0x5EFD70, 0x96BCA0) is not ported".to_string()),
        }
    }

    /// The character the local player controls: the construction-time hero until
    /// `CreatePlayerCharacter` attaches the player to the spawned one.
    pub fn local_character(&self) -> Option<u64> {
        self.player.borrow().roster.local().map(|p| p.character).filter(|&c| c != 0)
    }

    /// The local player's own guid (`Player.GetLocalPlayer`), the owner the HUD widgets are keyed by.
    pub fn local_player(&self) -> Option<u64> {
        self.player.borrow().roster.local().map(|p| p.guid).filter(|&g| g != 0)
    }

    /// `guid`'s position: its live entity's `Transform`, else its SceneObject row (an entity that is
    /// not realized); `None` when it has neither.
    fn position_of(&self, guid: u64) -> Option<[f32; 3]> {
        if let Some(t) = self.transform_of(guid) {
            return Some(t.translation.to_array());
        }
        let key = u32::try_from(self.resolve_guid(guid)).ok()?;
        // `FUN_00665AF0`: the RuntimeSceneObject record's place, which a round in flight moves, else the SceneObject row's.
        let guids = self.guids.borrow();
        guids.runtime_scene(key).map(|r| r.pos).or_else(|| guids.scene(key).map(|row| row.pos))
    }

    /// `0x590810`..`0x590A3B`: the rounds that left a weapon since the minds were told of the last ones. One whose weapon has no
    /// record any more is left out, as there (`0x5909DD`).
    pub fn shots_fired(&mut self) -> Vec<crate::ai::mind::Shot> {
        let mut shots = Vec::new();
        let mut rec = [[0u32; 4]];
        while self.weapon_events.consume(self.ai_channel, &mut rec) == 1 {
            let [weapon, event, _, _] = rec[0];
            if event != crate::combat::firing::EVENT_FIRED {
                continue;
            }
            let Some(entity) = self.guids.borrow().entity_of(weapon) else { continue };
            let Some(world) = &self.world else { continue };
            let Ok((by, dir)) = world.borrow().get::<&crate::combat::components::RuntimeWeapon>(entity).map(|r| (r.owner, r.aim_dir)) else { continue };
            // `0x590A24`: the zero vector it is asked into stays when the weapon is nowhere
            let from = self.position_of(u64::from(weapon)).unwrap_or_default();
            shots.push(crate::ai::mind::Shot { by, from: from.into(), dir: dir.into() });
        }
        shots
    }

    /// What the Minimap update `0x620280` reads for its owner (`0x620298`, `FUN_00665AF0`): the owner's position.
    /// INFERRED: the owner is a player's guid (`GuiMinimapUpdate` takes the same one), whose position is its
    /// character's; a guid with no player is asked as itself.
    pub fn minimap_owner_position(&self, owner: u64) -> Option<[f32; 3]> {
        let character = self.player.borrow().roster.by_guid(owner).map(|p| p.character);
        self.position_of(character.filter(|&c| c != 0).unwrap_or(owner))
    }

    /// Whether `Player.SetPlayerJoinedCallback` has a callback bound (and no
    /// `RemovePlayerJoinedCallback` cleared it since).
    pub fn player_joined_callback_bound(&self) -> bool {
        self.player.borrow().callbacks.bound_to(mercs2_player::callbacks::CallbackSlot::PlayerJoined(0)).is_some()
    }

    /// The engine's loading screen: `Some(true)` from the scripts' request for the `loading` game
    /// state (its enter shows the screen, `0x004B97E0` → `0x0060AFA0`; `levelbootstrap.lua:16`) until
    /// their `Gui.OnGlobalExit` (`0x005B4C20`: the screen fades out and closes; `mrxstate.lua:121`),
    /// `Some(false)` after it, `None` before either. `Net.SetLoadingScreen` is not it: without a
    /// network session that call does nothing (`0x005CB450`).
    pub fn loading_screen(&self) -> Option<bool> {
        self.loading_screen
    }

    /// The `Graphics.Camera.SetNearFar` / `RestoreNearFar` calls since the last take, in order.
    pub fn take_near_far(&mut self) -> Vec<NearFarCall> {
        std::mem::take(&mut self.near_far)
    }

    /// Publishes camera owner `owner`'s pose for this frame (the gameplay view's camera-to-world, from
    /// `mercs2_game::world`); `None` clears it. An owner past [`CAMERA_OWNERS`] is an error.
    pub fn set_camera_pose(&mut self, owner: usize, pose: Option<crate::projection::CameraPose>) -> Result<(), String> {
        let slot = self.camera_poses.get_mut(owner).ok_or_else(|| format!("camera owner {owner} is past the {CAMERA_OWNERS} owners"))?;
        *slot = pose;
        Ok(())
    }

    /// The viewers the AI asks who is looked at (`0x58E3F0`, filled each AI update): for the player of index 0 and of
    /// index 1 (`+0x2C`), one that has joined (`+0x30` not -1) gives the pose of his camera, owner 0 for a local player
    /// and owner index + 3 for a remote one (`+0x58` set, `0x58E449`..`0x58E47A`). A camera owner with no published pose
    /// gives no viewer; with none at all `0x591A60` answers no, as it does to a count of 0 (`0x591A71`).
    pub fn viewers(&self) -> Vec<crate::ai::fight::Viewer> {
        let player = self.player.borrow();
        (0..2u8)
            .filter_map(|index| player.roster.iter().find(|p| p.slot == index && p.viewport != -1))
            .filter_map(|p| self.camera_poses[if p.remote { usize::from(p.slot) + 3 } else { 0 }])
            .map(|pose| crate::ai::fight::Viewer { pos: pose.pos.into(), quat: pose.quat })
            .collect()
    }

    /// The camera slot a character reads: `FUN_006A39E0` is `FUN_00481C00` (PROVEN, `handoff/parity/ws-drop2/ledger.md`),
    /// which takes the slot from the character object's fields. The port models one gameplay camera, owner 0, and the
    /// character's fields are not read here (INFERRED: every character reads slot 0).
    fn camera_slot(&self, _character: u64) -> usize {
        0
    }

    /// The pose the character's camera slot publishes, `None` when that owner has none.
    fn camera_pose_for(&self, character: u64) -> Option<crate::projection::CameraPose> {
        self.camera_poses[self.camera_slot(character)]
    }

    /// Lends `ground` to the host while `f` runs (the Lua pump): the cfuncs that read the ground read it through the lent
    /// reader, and it is taken back when `f` returns or unwinds. The host is not borrowed while `f` runs.
    pub fn lend_ground<R>(host: &RefCell<Self>, ground: &dyn GroundRead, f: impl FnOnce() -> R) -> R {
        struct Lent<'a> {
            host: &'a RefCell<GameScriptHost>,
        }
        impl Drop for Lent<'_> {
            fn drop(&mut self) {
                self.host.borrow_mut().ground_lent = None;
            }
        }
        // SAFETY: the reference is stored only while `f` runs. `Lent` clears it when `f` returns or unwinds, so no cfunc
        // reads it after `ground` ends; the cfuncs run only inside `f` (the pump).
        let erased: &'static dyn GroundRead = unsafe { std::mem::transmute::<&dyn GroundRead, &'static dyn GroundRead>(ground) };
        host.borrow_mut().ground_lent = Some(erased);
        let _lent = Lent { host };
        f()
    }

    /// Lends `lent` (the Havok world to change, and the ground) to the host while `f` runs (the Lua pump), as
    /// [`Self::lend_ground`] lends the ground.
    pub fn lend_havok<R>(host: &RefCell<Self>, lent: &mut LentHavok<'_>, f: impl FnOnce() -> R) -> R {
        struct Lent<'a> {
            host: &'a RefCell<GameScriptHost>,
        }
        impl Drop for Lent<'_> {
            fn drop(&mut self) {
                self.host.borrow_mut().havok_lent = None;
            }
        }
        // SAFETY: the pointer is stored only while `f` runs and cleared when `f` returns or unwinds; the cfuncs that use it
        // run only inside `f`, one at a time, and none holds a reference made from it past its own call.
        let erased = (lent as *mut LentHavok<'_>).cast::<LentHavok<'static>>();
        host.borrow_mut().havok_lent = Some(erased);
        let _lent = Lent { host };
        f()
    }

    /// The ground reader of the pump in progress: the lent Havok world's, else the lent ground's.
    fn ground(&self) -> Option<&dyn GroundRead> {
        match self.havok_lent {
            // SAFETY: see [`Self::lend_havok`]; the pointer is live while it is set.
            Some(p) => Some(unsafe { &*p }),
            None => self.ground_lent,
        }
    }

    /// The surface height at (x, z) from the lent ground, or `None` (after one log line naming `0x4423A0`) when no ground
    /// is lent: the caller returns no object, never a default height.
    fn lent_surface_height(&self, x: f32, z: f32, caller: &str) -> Result<Option<f32>, String> {
        match self.ground() {
            Some(ground) => ground.surface_height(x, z).map(Some),
            None => {
                println!("[drop] {caller}: the ground query 0x4423A0 is not lent to the script pump (no ground to read); no object");
                Ok(None)
            }
        }
    }

    /// `FUN_00520DB0` from the fire path: the record `{weapon, hash, word, owner}` to the weapon event queue `0x01271990`. A
    /// full queue (`0x520DDF`) drops the record, as retail does; the first drop is logged.
    pub fn post_weapon_event(&mut self, rec: [u32; 4]) {
        if self.weapon_events.post(rec) == mercs2_core::broadcast::Posted::Full && !self.weapon_events_full_logged {
            self.weapon_events_full_logged = true;
            println!("[weapon] event queue 0x01271990 full (0x400 records): dropped {rec:08X?}");
        }
    }

    /// `0x4BDC60`: appends a camera message to the ring; a full ring ([`crate::camera_shake::RING_CAP`]) drops it.
    pub fn post_camera(&mut self, post: crate::camera_shake::CameraPost) {
        if self.camera_posts.len() < crate::camera_shake::RING_CAP {
            self.camera_posts.push(post);
        }
    }

    /// The camera messages posted since the last take, in post order (the camera pump `0x70F330` drains the ring
    /// before any camera updates).
    pub fn take_camera_posts(&mut self) -> Vec<crate::camera_shake::CameraPost> {
        std::mem::take(&mut self.camera_posts)
    }

    /// How many times the scripts called `Graphics.InitTinyGeometry` (`0x5B0520`, `mrxtaskmission.lua:14`)
    /// since the last take.
    pub fn take_tiny_inits(&mut self) -> u32 {
        std::mem::take(&mut self.tiny_inits)
    }

    /// The hero template the boot spawns (for the fired boot flow's `CreatePlayerCharacter`).
    pub fn hero_character(&self) -> &str {
        &self.hero_character
    }

    /// Drain the requested game states awaiting the state-machine service (the resident pump fires the
    /// matching `Event.GameStateChange` for each to advance the `MrxState` world-load chain).
    pub fn take_part_switches(&mut self) -> Vec<(u32, u32, bool)> {
        std::mem::take(&mut self.pending_part_switches)
    }
    /// The current play state's name hash ([`service_play_states`]); `None` before the first.
    pub fn play_state_hash(&self) -> Option<u32> {
        self.play_state.as_ref().map(|(s, _, _)| pandemic_hash_m2(s))
    }

    /// The word at `+2` of `guid`'s `RtDamageFlags` row, 0 without one (`0x5264F0`).
    pub fn damage_flags_word(&self, guid: u64) -> u16 {
        self.damage_flags.get(&guid).map_or(0, |w| w[1])
    }

    /// The `+0x3C` flag word of `guid`'s RTHuman record, `None` without one.
    pub fn rt_human_flags(&self, guid: u64) -> Option<u16> {
        let (Some(e), Some(world)) = (self.entity_of(guid), self.world.as_ref()) else { return None };
        let world = world.try_borrow().ok()?;
        let flags = world.get::<&mercs2_core::RtHuman>(e).ok().map(|r| r.flags_3c);
        flags
    }

    pub fn take_pending_game_states(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_game_states)
    }

    /// `[[0x1175CDC]+0x3C]`, the time scale `Sys.SetTimeScale` stored, which the frame step multiplies the sim dt by.
    pub fn time_scale(&self) -> f32 {
        self.settings.time_scale
    }

    /// `[0x1175A8D]`: the pause or the pda state is current. In a game that is not networked the frame step
    /// (`0x4F5530`, its third argument) then gives the simulation a dt of 0: the world's time stands while the
    /// menus, their movies and the GUI's events go on.
    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Whether this frame's input record takes the keyboard's menu actions 25..34 (`0x4FA768`: `[0xED4574]+0x18`
    /// not 0), counting the frame off. The ingame state's update with a PDA widget set (`0x4BD50B`), the pause
    /// state's (`0x4B9585`), the pda state's (`0x4BD83A`) and the pump while `[0x1175F2F]` is set (`0x4C09E9`)
    /// write 2.
    pub fn menu_keys(&mut self) -> bool {
        let on = self.menu_key_frames > 0;
        self.menu_key_frames = self.menu_key_frames.saturating_sub(1);
        on
    }

    /// Whether the pause state's enter reset the pad (`0x4FB580`) since the last call: the next record's
    /// previous held word is every button, so the first menu frame releases them all.
    pub fn take_menu_pad_reset(&mut self) -> bool {
        std::mem::take(&mut self.menu_pad_reset)
    }

    /// Queue an event for the GUI (`[0x1175FB0]+0x5C`). The posters (`0x6AB290`, `0x4B9510`, `0x6A0770`) add it
    /// only while the queue holds at most 0x40 (`cmp [list+8], 0x40; jg`) and drop it otherwise.
    pub fn post_gui(&mut self, post: GuiPost) -> bool {
        if self.gui_posts.len() > GUI_QUEUE_CAP {
            return false;
        }
        self.gui_posts.push(post);
        true
    }

    /// `[0x1176120]`: the player whose PDA is open.
    pub fn pda_player(&self) -> Option<u64> {
        self.pda_player
    }

    /// `0x6A0E30(player, argument, 0)`, the FSCommand `destinationMarker` (`0x61C2A2`): only with a PDA player
    /// (`[0x1176120]`). The argument is read with `sscanf("%d,%d")` (`0xBCE17C`); the player's GPS target takes the two
    /// as floats and 0 and is set (`+0x39C..+0x3A4`, `+0x398` = 1), and the GUI is told `SetGPSDest` with the player and
    /// `PosX`, `PosZ` (`0x6A0E9C..0x6A0F40`).
    pub fn set_gps_target(&mut self, argument: &str) {
        let Some(player) = self.pda_player else { return };
        let (x, z) = scan_two_ints(argument);
        let (x, z) = match (x, z) {
            (Some(x), Some(z)) => (x, z),
            // An int sscanf did not read is the stack's (undefined); 0 here.
            (x, z) => {
                println!("[gps] 0x6A0E45: sscanf(\"%d,%d\") read {x:?} {z:?} from {argument:?}; an unread value is retail's uninitialised stack, 0 here (retail defect)");
                (x.unwrap_or(0), z.unwrap_or(0))
            }
        };
        let (x, z) = (x as f32, z as f32);
        if let Some(p) = self.player_mut().roster.by_guid_mut(player) {
            p.gps_target = [x, z, 0.0];
            p.gps_slot = 1;
        }
        self.post_gui(GuiPost { event_type: "SetGPSDest", player: Some(player), fields: vec![("PosX".into(), f64::from(x)), ("PosZ".into(), f64::from(z))], texts: Vec::new() });
        // `[0xDFBD75]` (0 in single player, in the image and the captures), the byte after `Net.IsEnabled`'s.
        if self.net.borrow().multiplayer {
            println!("[unported] 0x006A0F66 SetGPSDest's network message 0x14 (owner: network)");
        }
    }

    /// `0x6A0FB0(player, 0)`, from `Player.ClearGPS` and the FSCommand `removeDestinationMarker` (`0x61C32E`, the PDA
    /// player). The GPS target is cleared (`+0x398` = 0) and the GUI is told `ClearGPSDest` with the player (posted while
    /// the GUI runs, `0x6A107E`, with no cap). Before that the player's PDA widget, when a Flash one, is sent `ClearGPS`
    /// (`0x6A0FE9` → `0x4FF5E0`; the x360 twin `0x82439190` invokes `ClearGPS` with no argument there), and the player's
    /// Minimap widget (`+0x394`) loses its route (`0x6A1016`).
    pub fn clear_gps_target(&mut self, player: u64) {
        let widgets = self.player_mut().roster.by_guid_mut(player).map(|p| {
            p.gps_slot = 0;
            (p.pda_widget, p.minimap_widget)
        });
        if let Some((pda, minimap)) = widgets {
            if self.hud.get(pda).is_some_and(|w| w.flash.is_some()) {
                self.gps_sends.push(crate::gps::Send::Clear { widget: pda });
            }
            if let Some(m) = self.hud.get_mut(minimap).and_then(|w| w.minimap.as_mut()) {
                m.route_start.set(mercs2_ui::ROUTE_POINTS);
            }
        }
        self.gui_posts.push(GuiPost { event_type: "ClearGPSDest", player: Some(player), fields: Vec::new(), texts: Vec::new() });
        if self.net.borrow().multiplayer {
            println!("[unported] 0x006A10AE ClearGPSDest's network message 0x15 (owner: network)");
        }
    }

    /// `SetPlayerPDAWidget(player, id)` (`0x5BA500`): the player object's `+0x390` takes the widget and
    /// `[0x1176120]` the player, before the id is checked (`0x5BA5E1`, `0x5BA5EB`). A widget asks for the `pda`
    /// state (`0x5BA61B`, `0x4BDD10` with `0xFA62754E`); a 0 clears `[0x1176120]` and asks for `ingame` when the
    /// player's last state change (`+0x450`, written by `0x6CD1E0`) was into `pda` (`0x5BA646`). With the player's GPS
    /// set (`+0x398`), its route goes to the new widget (`0x5BA623` → `0x4FF150`, [`crate::gps`]); `[0xED9C7C] =
    /// 0x609AE0(app)` is the input device's.
    pub fn set_player_pda_widget(&mut self, player: u64, widget: u64) {
        let gps = self.player_mut().roster.by_guid_mut(player).map(|p| {
            p.pda_widget = widget;
            p.gps_slot
        });
        if widget != 0 {
            self.pda_player = Some(player);
            if gps.is_some_and(|s| s != 0) {
                self.gps_sends.push(crate::gps::Send::Route { player });
            }
            self.pending_game_states.push("pda".to_string());
            println!("[unported] 0x00609AE0 SetPlayerPDAWidget({player:#x}, {widget}): the input device's PDA cursor (owner: input) is not set");
        } else {
            self.pda_player = None;
            let in_pda = self.play_state.as_ref().is_some_and(|(s, _, _)| pandemic_hash_m2(s) == STATE_PDA);
            if in_pda {
                self.pending_game_states.push("ingame".to_string());
            }
        }
    }

    /// The widget tree the scripts drive.
    pub fn widgets(&mut self) -> &mut crate::widgets::WidgetTree {
        &mut self.hud
    }

    /// Tell the widget tree the display it places widgets on: retail's render-view object `[0x00DFC2F8]`
    /// holds the configured width and height (`[0x00DFC328]`/`[0x00DFC32C]`, `0x007490E0`), one viewport
    /// covers all of it in two slots, aspect 1.0 until a script sets a screen ratio. Slot 0 is the global
    /// GUI's and slot 1 the one player's (`0x0085A740` count 1 fills slot 1; the new-game capture holds
    /// `[view+0x2B90] == 2`, primary slot `[view+0x2B92] == 0`, and the rect `(0, 0, 1600, 900)` in slots 0
    /// and 1; `[view+0x2BC4] == 1`). `Player.GetViewportId` answers 1 for the local player, so its widgets
    /// sit on slot 1.
    /// Called with the ini's back buffer ([`crate::ini::back_buffer`]) before any widget script runs, and
    /// again when the render target's size differs; see [`mercs2_ui::WidgetTree::set_viewports`].
    pub fn set_display(&mut self, size: [u32; 2]) -> Result<(), mercs2_ui::WidgetError> {
        let slot = mercs2_ui::ViewportSlot { left: 0, top: 0, right: size[0] as i32, bottom: size[1] as i32 };
        self.hud.set_viewports(mercs2_ui::ViewportTable { slots: vec![slot, slot], primary: 0, aspect: 1.0, layout: 1 })
    }

    /// The front end's process globals: the boot's ([`crate::shell::ShellLatches::at_boot`]) or those the last
    /// session left.
    pub fn set_shell_latches(&mut self, latches: crate::shell::ShellLatches) {
        self.shell_latches = latches;
    }

    pub fn shell_latches(&self) -> crate::shell::ShellLatches {
        self.shell_latches
    }

    /// The profile manager's push `0x616CC0` as the profile manager's last sign-in state calls it (`0x635FB0`:
    /// argument 0; the sign-in check set the save device's busy byte, `0x615554`), with this session's sources.
    pub fn signin_profile_push(&mut self) -> Option<crate::options::Reply> {
        let sources = self.option_sources();
        let options = self.options.as_mut()?;
        options.set_sources(sources);
        Some(options.profile_push(false, true))
    }

    pub fn widgets_ref(&self) -> &crate::widgets::WidgetTree {
        &self.hud
    }

    /// Give the option pages their record, read from the install's `Mercs2.ini`.
    pub fn attach_options(&mut self, options: crate::options::Options) {
        self.options = Some(options);
    }

    /// The display's modes and the adapter, for the video pages.
    pub fn attach_display(&mut self, modes: &[(u32, u32, u32)], device: crate::options::Device) -> Result<(), String> {
        self.options.as_mut().ok_or("no options loaded")?.attach_display(modes, device)
    }

    /// The display changes the option pages asked for since the last call, for the window and the
    /// renderer to make.
    pub fn take_display_effects(&mut self) -> Vec<crate::options::Effect> {
        std::mem::take(&mut self.display_effects)
    }

    /// Whether a key down now answers a rebind on the remap page.
    pub fn capturing_key(&self) -> bool {
        self.options.as_ref().is_some_and(|o| o.capturing_key())
    }

    /// The key down, by its id in retail's key table, that answers a rebind.
    pub fn key_down(&mut self, key: u16) -> Result<(), String> {
        let reply = self.options.as_mut().ok_or("no options loaded")?.key_down(key)?;
        self.apply_options(reply);
        Ok(())
    }

    /// The pads, for the control pages.
    pub fn attach_pads(&mut self, pads: &[crate::controls::Pad]) -> Result<(), String> {
        self.options.as_mut().ok_or("no options loaded")?.attach_pads(pads)
    }

    /// One frame of the first pad's inputs held, by joystick vocabulary index.
    pub fn pad_frame(&mut self, held: &[u8]) -> Result<(), String> {
        let reply = self.options.as_mut().ok_or("no options loaded")?.pad_frame(held)?;
        self.apply_options(reply);
        Ok(())
    }

    /// `0x636280(widget, found)` (body `0x246EA60`): the profile manager takes `widget` (`+0xA884`) and the flag
    /// (`+0xA865`), unless it holds a menu's widget and is asked to drop it for the finder's; a widget it did not
    /// hold gets `0x61C060`'s sends and `profileName` (`0x246EAB1..`).
    fn profile_manager_widget(&mut self, widget: Option<u64>, found: bool) {
        if self.profile_widget.is_some() && !self.profile_widget_found && widget.is_none() && found {
            return;
        }
        let changed = self.profile_widget != widget;
        self.profile_widget = widget;
        self.profile_widget_found = found;
        if let (Some(w), true) = (widget, changed) {
            for (name, value) in crate::flash::PLATFORM_CALLS {
                self.hud.request_flash(w, mercs2_ui::FlashRequest::Invoke { name: name.into(), args: vec![mercs2_ui::FlashArg::Text(value.into())] });
            }
            let name = self.profile_name();
            self.hud.request_flash(w, mercs2_ui::FlashRequest::Invoke { name: "profileName".into(), args: vec![mercs2_ui::FlashArg::Text(name)] });
        }
    }

    /// The bookkeeping of the shell finder `0x609940` (`0x609A70..0x609AC8`): the shell's Flash widget, when up,
    /// becomes the profile manager's with the flag set; with none, a finder's widget or none is dropped.
    pub fn profile_finder(&mut self, found: Option<u64>) {
        match found {
            Some(w) => {
                if self.profile_widget != Some(w) {
                    println!("[unported] 0x00609A98 0x61C060 for the shell's widget {w} the finder took: the shell's own startup sends them (Shell::step_startup)");
                }
                self.profile_widget = Some(w);
                self.profile_widget_found = true;
            }
            None if self.profile_widget.is_none() || self.profile_widget_found => {
                self.profile_widget = None;
                self.profile_widget_found = true;
            }
            None => {}
        }
    }

    /// Whether the profile manager's message box is up (`[0x1175FBE]`).
    pub fn message_box_open(&self) -> bool {
        self.message_box.open
    }

    /// `0x615680`: the profile manager's message box, through `onlineError` when its widget came from the finder
    /// (`+0xA865`), else `onlineMessage`, on its widget (`+0xA884`; with none the finder's, and none in play). A
    /// box already up with the same keys, or with a higher priority, stays.
    fn open_message_box(&mut self, ask: Ask, name: &str) -> bool {
        let hash = pandemic_hash_m2(name);
        let b = &self.message_box;
        if b.open && ((b.ask.title, b.ask.text, b.ask.yes, b.ask.no, b.name, b.ask.buttons) == (ask.title, ask.text, ask.yes, ask.no, hash, ask.buttons) || b.ask.priority > ask.priority) {
            return false;
        }
        let Some(widget) = self.profile_widget else { return false };
        let key = |k: u32| if k == 0 { String::new() } else { format!("[0x{k:08X}]") };
        use mercs2_ui::FlashArg::{Bool, Number, Text};
        let args = vec![
            Text(key(ask.title)),
            Text(key(ask.text)),
            Number(ask.buttons as f64),
            Text(key(ask.yes)),
            Text(key(ask.no)),
            Text(name.into()),
            Bool(ask.buttons == 2 && ask.cancel),
            Bool(ask.last),
        ];
        let function = if self.profile_widget_found { "onlineError" } else { "onlineMessage" };
        self.hud.request_flash(widget, mercs2_ui::FlashRequest::Invoke { name: function.into(), args });
        self.message_box = MessageBox { open: true, ask, name: hash, id: self.message_box.id };
        true
    }

    /// `0x6158C0`: the box closes (`onlineErrorClose` / `onlineMessageClose` by `+0xA865`) and its state clears.
    fn close_message_box(&mut self) {
        if let Some(widget) = self.profile_widget {
            let function = if self.profile_widget_found { "onlineErrorClose" } else { "onlineMessageClose" };
            self.hud.request_flash(widget, mercs2_ui::FlashRequest::Invoke { name: function.into(), args: Vec::new() });
        }
        self.message_box.open = false;
        self.message_box.id = 0;
    }

    /// `0x6168F0`, which `0x60DE80` calls for six commands: each opens its question and the box's id
    /// (`[0x1175FE4]`) records which. Answers whether `command` was one of them.
    pub fn message_command(&mut self, command: &str, _argument: &str) -> bool {
        const YES: u32 = 0xAF4B_6E11;
        const NO: u32 = 0xC9A7_EABD;
        const SURE: u32 = 0x9B47_6854;
        let ask = |title, text, buttons, yes, no| Ask { title, text, buttons, yes, no, cancel: true, priority: 0, last: false };
        let (ask, id) = match pandemic_hash_m2(command) {
            0xCBEC_E190 => (ask(SURE, 0x1C55_A948, 2, YES, NO), 0xE),
            0x23A6_816A => (ask(SURE, 0x8BCB_D1D7, 2, YES, NO), 10),
            // `messageQuitGame`: a client's quit asks its own question (`0x61698A`, `0x5A1580`).
            0x716F_2D21 => {
                println!("[unported] 0x0061698A 0x5A1580: the profile manager's client save flags +0xA86B / +0xA869 (owner: profile and saves); answers 0, as every capture holds");
                (ask(SURE, 0xE5C9_F6C4, 2, YES, NO), 0x10)
            }
            0xAE49_2F15 => (ask(0x1A7C_4871, 0xFE38_7FDB, 1, 0x4C75_712E, 0), 0x33),
            0xCFAD_7513 => (ask(SURE, 0xC7E9_B207, 2, YES, NO), 0xB),
            0xF5D6_45DC => (ask(SURE, 0x2BC6_3A69, 2, YES, NO), 0x12),
            _ => return false,
        };
        // The box's name, the movie's `MessageGoTo`, is the command itself (`0x60E1A8`: `mov eax, edi`).
        let name: String = command.chars().take(63).collect();
        if self.open_message_box(ask, &name) {
            self.message_box.id = id;
        }
        true
    }

    /// `messageButton` (`0x60DE80` → `0x615A10`): the answer to the open box, by its id. Answers whether the box
    /// took it; an id whose answer is not ported is named.
    pub fn message_button(&mut self, argument: &str) -> bool {
        let button = crate::options::atoi(argument);
        match self.message_box.id {
            0xF | 0x10 | 0x25 | 0x26 | 0x27 | 0x29 | 0x2A | 0x33 => self.close_message_box(),
            10 | 0xB | 0xE => {
                if button == 0 || button == 2 {
                    self.close_message_box();
                }
            }
            0 => return false,
            id => println!("[unported] 0x00615A10 messageButton({argument}) for box {id:#x}: its answer (owner: profile and saves)"),
        }
        true
    }

    /// `0x634810`: the string of the profile's character (`[0x1176054]+0x61`), else `Player` (`0xBB9890`),
    /// at most 31 characters.
    fn profile_name(&self) -> String {
        let key = match self.player.borrow().profile.character {
            1 => 0xA50B_3199,
            2 => 0x91B5_8829,
            3 => 0xD2E6_FA12,
            _ => 0xA64B_06B9,
        };
        let name = self.options.as_ref().and_then(|o| o.string(key)).unwrap_or("Player");
        String::from_utf16_lossy(&name.encode_utf16().take(31).collect::<Vec<u16>>())
    }

    /// What the options' pause and profile pushes read from the profile, the network manager and `Net`.
    fn option_sources(&self) -> crate::options::Sources {
        let net = self.net.borrow();
        crate::options::Sources {
            profile: self.player.borrow().profile,
            session: net.session.clone(),
            net_enabled: net.enabled,
            client: net.mode == NetMode::Client,
            server: net.mode == NetMode::Server,
            profile_name: self.profile_name(),
            level: self.level.clone(),
        }
    }

    /// Push an options reply's values into the shell movie and make its changes: sound here, the
    /// display's through [`Self::take_display_effects`].
    /// The funnel's widget is the pause menu `[0x1175F4C]`, else the shell's (`0x5C38CC`, `0x5C4F00`).
    fn apply_options(&mut self, reply: crate::options::Reply) {
        let target = self.pause_menu_widget.unwrap_or(mercs2_ui::SHELL_MOVIE);
        for (name, args) in reply.invokes {
            self.hud.request_flash(target, mercs2_ui::FlashRequest::Invoke { name: name.into(), args });
        }
        for line in reply.unported {
            println!("[unported] {line}");
        }
        for effect in reply.effects {
            match effect {
                crate::options::Effect::CategoryVolume { category, volume } => self.audio.borrow_mut().set_category_volume(category, volume, 0.0),
                crate::options::Effect::Tutorials(on) => mercs2_script::EngineHost::sys_set_tutorials_enabled(self, on),
                display => self.display_effects.push(display),
            }
        }
    }

    /// Whether a script called `Sys.StartSingleplayer`.
    pub fn singleplayer_started(&self) -> bool {
        self.settings.singleplayer
    }

    /// SetTransform on `guid`'s SceneObject row (its re-cell follows at the executor's next step) and
    /// on its live entity. `f` edits the transform in place.
    fn set_transform(&mut self, guid: u64, f: impl Fn(&mut [f32; 3], &mut [f32; 4])) {
        let key = self.resolve_guid(guid);
        if let Ok(k) = u32::try_from(key) {
            let gm = &mut *self.guids.borrow_mut();
            if let Some(row) = gm.scene(k).copied() {
                let (mut pos, mut quat) = (row.pos, row.quat);
                f(&mut pos, &mut quat);
                gm.set_transform(k, pos, quat);
            }
        }
        self.with_transform_mut(key, |t| {
            let (mut pos, mut quat) = (t.translation.to_array(), t.rotation.to_array());
            f(&mut pos, &mut quat);
            t.translation = pos.into();
            t.rotation = mercs2_core::glam::Quat::from_array(quat);
        });
    }
}

/// The drop-zone record's `+0x28` from `Ai.TestDropZone`: the binding's `F+0x60`, which it never writes (`0x5A9B90`;
/// retail-defect catalog 112). The rays pass over the object of that guid. The word all eight records held in the original's
/// film `supply/drop_zone_answers2` (`1219_184502`, record words `+0x28`), a stack value that is no object's guid.
const BINDING_KEY2: u32 = 0x1FBF_EF60;

/// The weight of a script's goal (`0x5A4860`).
fn goal_weight(priority: mercs2_script::AiPriority<'_>) -> f32 {
    use crate::ai::mind::{priority_weight, SCRIPT_WEIGHT};
    match priority {
        mercs2_script::AiPriority::Number(n) if n >= 0.0 => n,
        mercs2_script::AiPriority::Name(n) => priority_weight(mercs2_formats::hash::pandemic_hash_m2(n)).unwrap_or(SCRIPT_WEIGHT),
        _ => SCRIPT_WEIGHT,
    }
}

impl GameScriptHost {
    /// The guid has a render instance (`0x649C60`): a live entity, or one `SetVisible(false)` took out of the picture.
    fn has_instance(&self, resolved: u64) -> bool {
        if resolved == self.hero || self.entity_of(resolved).is_some() {
            return true;
        }
        let Ok(key) = u32::try_from(resolved) else { return false };
        // The entity is rebuilt at the next presented step after a show; the SceneObject row stays through it.
        self.guids.borrow().scene(key).is_some() || self.stream.as_ref().is_some_and(|s| s.try_borrow().is_ok_and(|s| s.is_hidden(key)))
    }
    /// `FUN_005F8390`'s label expression on `g` (as `Pg.GetObjectsInArea` and `Pg.FastCollect*` apply it): false for an
    /// object with no label at all (`0x5F8E50`), and for an expression the evaluator rejects; no expression passes.
    fn passes_label_filter(&self, g: u64, filter: Option<&str>) -> bool {
        let Some(expr) = filter else { return true };
        self.label_total(g) > 0 && mercs2_core::object_filter::eval_label_expr(expr, &|l: &str| self.object_has_label(g, l)).unwrap_or(false)
    }
    /// How many `Label` rows `g` has, its own and its template's (`0x5F8E50`).
    fn label_total(&self, g: u64) -> usize {
        let own = self.object_labels.get(&g).map_or(0, |s| s.len());
        let template = match (self.stream.as_ref(), u32::try_from(g)) {
            (Some(stream), Ok(key)) => stream.borrow().label_count(key),
            _ => 0,
        };
        own + template
    }
    /// The ObjectFilter `handle` on `g` as `0x5F8390` evaluates it: the object set, else the label expression, which
    /// also answers false for an object with no label at all (`0x5F8E50`).
    fn passes_object_filter(&self, handle: u64, g: u64) -> bool {
        let by_set = self.object_filters.get(handle).is_some_and(|f| {
            f.use_players || f.include.contains(&g) || f.include.contains(&mercs2_player::roster::ANY_CHARACTER_SENTINEL)
        });
        let unlabelled = self.object_filters.get(handle).is_some_and(|f| !f.expr.is_empty()) && !by_set && self.label_total(g) == 0;
        !unlabelled && self.object_filter_eval(handle, g)
    }
}

impl EngineHost for GameScriptHost {
    /// The local player's slot 0. The slot's let-through mask is all bits: what the exe writes to it is not read yet
    /// (the GUI clears it in menus, `gui_widgets/README.md`), so gameplay answers every button.
    fn pad_state(&self, slot: u8) -> Option<mercs2_script::PadState> {
        if slot != 0 {
            return None;
        }
        let player = self.player();
        let local = player.roster.local()?;
        let (pressed, held, released) = self.pad_bits;
        Some(mercs2_script::PadState {
            pressed,
            held,
            released,
            mask: u64::MAX,
            input_enabled: local.input_enabled,
            input_enabled_secondary: local.input_enabled_secondary,
        })
    }
    fn player_slot(&self, guid: u64) -> Option<u8> {
        let player = self.player();
        (player.roster.local()?.guid == guid).then_some(0)
    }
    fn set_pad_bits(&mut self, pressed: u64, held: u64, released: u64) {
        self.pad_bits = (pressed, held, released);
    }
    fn set_player_pda_widget(&mut self, player: u64, widget: u64) {
        GameScriptHost::set_player_pda_widget(self, player, widget);
    }
    fn clear_gps(&mut self, player: u64) {
        self.clear_gps_target(player);
    }
    fn set_minimap_owner(&mut self, widget: u64, owner: u64) {
        if let Some(p) = self.player_mut().roster.by_guid_mut(owner) {
            p.minimap_widget = widget;
        }
    }
    /// `SetFlashPauseMenu` first hands the widget to the profile manager (`0x636280(widget, 0)` at
    /// `0x5BB693`): a widget it did not hold gets `0x61C060`'s sends and `profileName`.
    fn set_flash_pause_menu(&mut self, widget: Option<u64>) {
        if let Some(w) = widget {
            // `0x5BB682`: the profile manager's push `0x616CC0(widget, 1)` comes first.
            let sources = self.option_sources();
            if let Some(options) = self.options.as_mut() {
                options.set_sources(sources);
                // The save device's busy byte: the boot clears it (`0x4C4196`) and no save runs in play.
                let reply = options.profile_push(true, false);
                for (name, args) in reply.invokes {
                    self.hud.request_flash(w, mercs2_ui::FlashRequest::Invoke { name: name.into(), args });
                }
                for line in reply.unported {
                    println!("[unported] {line}");
                }
                println!("[unported] 0x006172CF the push's tail in play: the save list 0x617390 reads the profile manager's enumerated saves (+0x37D8), which play does not hold (owner: profile and saves); startShell's latch [0x1175FBC] is set after a front end");
            }
            self.profile_manager_widget(Some(w), false);
            if let Some(options) = self.options.as_mut() {
                options.arm_pause_variables();
            }
        }
        self.pause_menu_widget = widget;
    }
    fn flash_pause_menu(&self) -> Option<u64> {
        self.pause_menu_widget
    }
    fn log(&mut self, source: &str, msg: &str) {
        if source == "lua" {
            self.lua_log_lines += 1;
            // loadprobe phase 20 — the world-load state machine reached GlobalExit ("world fully loaded").
            if msg.contains("GlobalExit - Complete") {
                self.world_load_complete = true;
            }
            // The world's streaming layers all loaded (MrxLayerManager fulfilled every request) — the
            // real streaming milestone the master-script boot drives (loadprobe 16/18-19 territory).
            if msg.contains("All layer operations processed and fulfilled") {
                self.world_layers_loaded = true;
            }
        }
        println!("[{source}] {msg}");
    }
    fn get_level_name(&self) -> String {
        self.level.clone()
    }
    /// `Object.GetVelocity` (`FUN_005CC700`): the length of the object's velocity vector in m/s, 0 when the object has none.
    /// A car's is its body's ([`crate::havok::BodyVelocity`], written each step by `HavokGame::car_transforms`).
    fn object_velocity(&self, guid: u64) -> f32 {
        let Some(e) = self.entity_of(guid) else { return 0.0 };
        let Some(world) = self.world.as_ref() else { return 0.0 };
        let world = world.borrow();
        world.get::<&crate::havok::BodyVelocity>(e).map(|v| v.0.length()).unwrap_or(0.0)
    }
    /// Forwards to the inherent [`GameScriptHost::landing_zones`] — needed because the binding reaches
    /// this host through `dyn EngineHost`, which cannot see inherent methods.
    fn landing_zones(&self, slot: u32) -> Vec<(u32, u64)> {
        GameScriptHost::landing_zones(self, slot)
    }
    /// `Vehicle.Enter(veh, rider, seat)` (`0x5E8060`): the seat of `veh` the type `seat` names
    /// ([`crate::game_world::StreamingWorld::seat_by_type`]), then the immediate seat `0x539FF0`
    /// ([`crate::game_world::StreamingWorld::immediate_seat`]), which writes the RiderLink relation `0xDF8408`; no seat
    /// found answers nil (here false, `0x5E81B5`). DEPARTURE: `bImmediate` false takes the animated entrance enter in
    /// retail (`0x535CC0` → `0x538FE0`, `0x5E81F1`), not ported: the port seats at once.
    ///
    /// The `ObjectInSeat` events (the old seat's exit when the rider changes seats, then the enter) are queued rather
    /// than fired inline because this call arrives FROM Lua ([`GameScriptHost::pending_seat_events`]). A nil rider or
    /// vehicle cannot be seated (`0x59FF50` fails: nil); no streaming world attached, or one borrowed during the
    /// binding, is an error.
    fn vehicle_enter(&mut self, veh: u64, rider: u64, seat: &str) -> bool {
        if veh == 0 || rider == 0 {
            return false;
        }
        let stream = self.stream.clone().unwrap_or_else(|| panic!("[riding] Vehicle.Enter (0x5E8060): no streaming world attached: the seats are its RiderLink and SeatLink relations"));
        let mut sw = stream.try_borrow_mut().unwrap_or_else(|_| panic!("[riding] Vehicle.Enter (0x5E8060): the streaming world is borrowed during the binding"));
        let key = |g: u64| u32::try_from(g).unwrap_or_else(|_| panic!("[riding] Vehicle.Enter (0x5E8060): 0x{g:X} is not a 32-bit key"));
        let (v, r) = (key(veh), key(rider));
        let Some(target) = sw.seat_by_type(v, seat) else { return false };
        let old = sw.seat_of_rider(r).map(|s| (u64::from(sw.seat_vehicle(s)), Self::seat_code_in(&sw, s).to_string(), s));
        let seated = sw.immediate_seat(r, target).unwrap_or_else(|e| panic!("[riding] {e}"));
        if seated {
            let code = Self::seat_code_in(&sw, target).to_string();
            drop(sw);
            if let Some((old_veh, old_code, old_seat)) = old {
                if old_seat != target {
                    self.pending_seat_events.push((rider, old_veh, old_code, "x"));
                }
            }
            self.pending_seat_events.push((rider, veh, code, "e"));
        }
        seated
    }

    /// `Vehicle.Enter(veh, rider, seat, false)` (`0x5E81F1`): the seat the type names, the entrance that leads to it
    /// ([`crate::game_world::StreamingWorld::enter_entrance`], INFERRED for `0x535CC0`) and the entrance enter `0x538FE0`
    /// ([`Self::entrance_enter`]): the rider walks to the door and gets in by the six actions, each clip through his action player.
    /// A refused enter posts its kind-1 link event (taken by [`Self::take_link_events`]). No seat or no entrance answers nil
    /// (here false, `0x5E81B5`).
    fn vehicle_enter_animated(&mut self, veh: u64, rider: u64, seat: &str) -> bool {
        let (Ok(v), Ok(r)) = (u32::try_from(veh), u32::try_from(rider)) else { return false };
        if v == 0 || r == 0 {
            return false;
        }
        let Some(stream) = self.stream.clone() else { return false };
        let entrance = match stream.try_borrow() {
            Ok(sw) => sw.seat_by_type(v, seat).and_then(|s| sw.enter_entrance(s)),
            Err(_) => {
                println!("[riding] LOG: Vehicle.Enter (0x5E8060): the streaming world is borrowed during the binding; the animated enter of 0x{r:08X} is not started");
                return false;
            }
        };
        let Some(entrance) = entrance else { return false };
        match self.entrance_enter(r, entrance, true) {
            Ok(event) => {
                self.pending_link_events.extend(event);
                true
            }
            Err(e) => {
                println!("[riding] LOG: Vehicle.Enter (0x5E8060): the animated enter 0x538FE0 of 0x{r:08X} failed and the game goes on: {e}");
                false
            }
        }
    }

    /// `Vehicle.Exit(vehicle, rider, false)` (`0x5E84xx` -> `0x53A9F0(rider, 0, 0)`): the rider leaves by the animated exit, which
    /// the game starts ([`Self::take_animated_exits`]) because it reads the vehicle's speed from the physics. False when he sits in
    /// no seat.
    fn vehicle_exit_animated(&mut self, rider: u64) -> bool {
        let Ok(r) = u32::try_from(rider) else { return false };
        let Some(stream) = self.stream.clone() else { return false };
        let seated = stream.try_borrow().is_ok_and(|sw| sw.seat_of_rider(r).is_some());
        if seated {
            self.pending_animated_exits.push(r);
        }
        seated
    }

    /// `Vehicle.Exit(rider)`: the immediate exit of the rider's seat ([`crate::game_world::StreamingWorld::immediate_exit`])
    /// and the exit event. False if the rider sits in no seat.
    fn vehicle_exit(&mut self, rider: u64) -> bool {
        let Some(stream) = self.stream.clone() else { return false };
        let Ok(r) = u32::try_from(rider) else { return false };
        let mut sw = stream.try_borrow_mut().unwrap_or_else(|_| panic!("[riding] Vehicle.Exit: the streaming world is borrowed during the binding"));
        let Some(seat) = sw.seat_of_rider(r) else { return false };
        let (veh, code) = (u64::from(sw.seat_vehicle(seat)), Self::seat_code_in(&sw, seat).to_string());
        let left = sw.immediate_exit(r).unwrap_or_else(|e| panic!("[riding] {e}"));
        drop(sw);
        if left {
            self.pending_seat_events.push((rider, veh, code, "x"));
        }
        left
    }

    /// `Vehicle.OpenDoor(veh, door)` (`0x5E8C10`) and `Vehicle.CloseDoor(veh, door)` (`0x5E8CF0`, the same shape: INFERRED
    /// from its neighbour): the record `{0 or 1, vehicle, hash of the door's name, 0}` on the door ring (`0x4E57D0`). A
    /// nil vehicle (`0x59FF50` fails) posts nothing.
    fn vehicle_set_door(&mut self, veh: u64, door: &str, open: bool) {
        let Ok(vehicle) = u32::try_from(veh) else { return };
        if vehicle == 0 {
            return;
        }
        let kind = if open { mercs2_anim::bone_controllers::door_message::OPEN } else { mercs2_anim::bone_controllers::door_message::CLOSE };
        self.post_door(mercs2_anim::bone_controllers::DoorMessage { kind, entity: vehicle, name: pandemic_hash_m2(door), flag: 0 });
    }

    /// `Vehicle.GetDriver(veh)` (`0x5E7030`): the driver the lookup `0x5362E0` finds over the vehicle's seats
    /// ([`crate::havok::car_driver`] on [`crate::havok::ScriptSeats::of_stream`]); 0 (nil) for an empty driver seat. With no
    /// streaming world attached there are no seats, so the answer is nil, printed as such; so is a key past 32 bits.
    /// A streaming world borrowed during the binding stays an error (as [`Self::vehicle_enter`]).
    fn vehicle_of_seat(&self, seat: u64) -> u64 {
        let Ok(seat) = u32::try_from(seat) else { return 0 };
        self.seat_view(|sw| u64::from(sw.seat_vehicle(seat))).unwrap_or(0)
    }
    fn vehicle_driver(&self, veh: u64) -> u64 {
        let Some(stream) = self.stream.clone() else {
            println!("[riding] Vehicle.GetDriver (0x5E7030): no streaming world attached, so no seat is read: nil");
            return 0;
        };
        let sw = stream.try_borrow().unwrap_or_else(|_| panic!("[riding] Vehicle.GetDriver (0x5E7030): the streaming world is borrowed during the binding"));
        let Ok(vehicle) = u32::try_from(veh) else {
            println!("[riding] Vehicle.GetDriver (0x5E7030): 0x{veh:X} is not a 32-bit key, so no seat holds it: nil");
            return 0;
        };
        u64::from(crate::havok::car_driver(vehicle, &mut crate::havok::ScriptSeats::of_stream(&sw)))
    }

    /// `Vehicle.GetRiders(veh, kinds)` (`0x5E6C80`): [`crate::game_world::StreamingWorld::riders_in`] (the SeatLink rows of
    /// the vehicle, each seat's RiderLink rows), each rider kept when the seat's kind is in `kinds`. The mask is the
    /// characters `c` 4, `d` 1, `g` 2, `p` 8 (`0x5E6CD0..`, `tolower`); with a mask the seat's `SeatParameters` row is read
    /// and a seat without one is skipped (`0x5E6EE0`), with no mask (no such character) every rider is taken.
    fn vehicle_riders(&self, veh: u64, kinds: &str) -> Vec<u64> {
        let Ok(vehicle) = u32::try_from(veh) else { return Vec::new() };
        let mask = kinds.chars().fold(0u8, |m, c| match c.to_ascii_lowercase() {
            'c' => m | 4,
            'd' => m | 1,
            'g' => m | 2,
            'p' => m | 8,
            _ => m,
        });
        self.seat_view(|sw| {
            sw.riders_in(vehicle)
                .into_iter()
                .filter(|&(_, seat)| {
                    // The seat's own bits (`0x5E6F0F..0x5E6F1B`: word & 7, 0 is 8) meet the mask as bits, so a seat with
                    // two kind bits answers to both characters.
                    mask == 0
                        || sw.seat_flags(seat).is_some_and(|f| {
                            let bits = (f.word & 7) as u8;
                            (if bits == 0 { 8 } else { bits }) & mask != 0
                        })
                })
                .map(|(rider, _)| u64::from(rider))
                .collect()
        })
        .unwrap_or_default()
    }

    /// `Vehicle.GetFromRider(rider)` (`0x5E70F0`): the vehicle of the seat the rider's RiderLink row names
    /// ([`crate::game_world::StreamingWorld::seat_of_rider`], [`crate::game_world::StreamingWorld::seat_vehicle`]); 0 (nil)
    /// for a rider in no seat. PROVEN by the original's recording (`player/controlled_object`: the car).
    fn vehicle_from_rider(&self, rider: u64) -> u64 {
        self.seat_of(rider).map_or(0, |(vehicle, _)| vehicle)
    }

    /// `Vehicle.Usable(veh, usable)` (`0x5E96C0`): the vehicle's `AiUnUsable` row (container `0x17C0558`, `0x5857E0` finds
    /// it): true removes it (`0x5E0580`), false adds one when there is none (SecuROM stub `0x32A0000`). The port holds no
    /// such container (`game_world.rs` `destroy_seats`) and no AI reader of it, so the set is kept here and named once.
    fn vehicle_set_usable(&mut self, veh: u64, usable: bool) {
        if usable {
            self.ai_unusable.remove(&veh);
        } else {
            self.ai_unusable.insert(veh);
        }
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x005E96C0 Vehicle.Usable: the AiUnUsable rows (0x17C0558) are kept, but the AI's vehicle choice does not read them (AI stream)");
        }
    }

    /// `Vehicle.GetSeatFromRider(rider)`: the kind of the rider's seat ([`Self::seat_of`]), `""` when it sits in none.
    /// DIVERGENCE (the binding's type, `mercs2_script`): on PC `Vehicle.GetSeatFromRider` and `Object.InSeat` are one
    /// function, `0x5CD9F0`, which pushes the seat's key (a light userdata) or nil.
    fn vehicle_seat_from_rider(&self, rider: u64) -> String {
        self.seat_of(rider).map(|(_, s)| s.to_string()).unwrap_or_default()
    }

    /// `Object.InSeat(guid)`: the key of the seat `guid` sits in ([`crate::game_world::StreamingWorld::seat_of_rider`]).
    fn object_seat(&self, guid: u64) -> u64 {
        let rider = u32::try_from(guid).unwrap_or(0);
        self.seat_view(|sw| sw.seat_of_rider(rider).map(u64::from)).flatten().unwrap_or(0)
    }

    /// `Object.InVehicle(guid)`: whether `guid` sits in a seat ([`Self::seat_of`]).
    fn object_in_seat(&self, guid: u64) -> bool {
        self.seat_of(guid).is_some()
    }

    fn guid_by_name(&mut self, name: &str) -> u64 {
        // A name `Object.SetName` gave wins.
        if let Some(g) = self.by_name.get(name).copied() {
            return g;
        }
        // The name index (`0x5D3220`): the hash of the name the loaded layers registered, the earliest
        // registration winning. 0 (nil) when no loaded layer names it.
        self.guids.borrow().key_by_name_hash(pandemic_hash_m2(name)).map_or(0, u64::from)
    }
    fn guids(&self) -> Rc<RefCell<GuidMap>> {
        self.guids.clone()
    }
    fn object_activation_state(&self, guid: u64) -> Option<u8> {
        self.guids.borrow().state(u32::try_from(self.resolve_guid(guid)).ok()?)
    }
    /// The `Ai` row `0x017BD1C8` (`0x5857E0`): the key's template's, as [`crate::game_world::StreamingWorld::has_ai_record`]
    /// reads it. No streaming world, or one borrowed, holds no row to read: false.
    fn object_has_ai_row(&self, guid: u64) -> bool {
        let Ok(key) = u32::try_from(self.resolve_guid(guid)) else { return false };
        let Some(stream) = self.stream.clone() else { return false };
        stream.try_borrow().is_ok_and(|s| s.has_ai_record(key))
    }
    /// `0x58F030`: the AI manager's record of the key is in state 1 and holds its agent.
    fn object_ai_agent_live(&self, guid: u64) -> bool {
        let Ok(key) = u32::try_from(self.resolve_guid(guid)) else { return false };
        self.ai.borrow().state_record(key).is_some_and(|r| r.state() == 1 && r.agent.is_some())
    }
    /// `[R + 0x50]` of `0x432740`'s owner, from the Havok links lent to the pump ([`GroundRead::owner_links`]). With nothing
    /// lent the owner is unread: one line, and no owner.
    fn object_physics_owner_links(&self, guid: u64) -> Option<usize> {
        let key = u32::try_from(self.resolve_guid(guid)).ok()?;
        match self.ground() {
            Some(lent) => lent.owner_links(key),
            None => {
                static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    println!("[unported] 0x005F2770 Event.ObjectIsReady: the physics owners (0x17BF888) are not lent to this pump; no owner is read");
                }
                None
            }
        }
    }
    /// `Object.GetHibernationDistance(guid)` (`0x005CF420`): the `Distance` of the HibernationControl row keyed by `guid`
    /// (the table lookup `0x5857E0`), else the placed or spawned entity's record, its own else its template's (the climb
    /// `0x649C00` takes; [`crate::game_world::StreamingWorld::placed_hibernation`]), else `DAT_00DFDB5C` = -1.0. The key is
    /// the 32-bit value (`0x59FF50` stores `*value` in an int). With no streaming world attached no row is read, and the
    /// answer is the default, printed as such; so is a key past 32 bits. A streaming world borrowed during the binding stays
    /// an error (as [`Self::vehicle_enter`]).
    fn object_hibernation_distance(&self, guid: u64) -> f32 {
        const DAT_00DFDB5C: f32 = -1.0;
        let Some(stream) = self.stream.clone() else {
            println!("[hibernation] Object.GetHibernationDistance (0x5CF420): no streaming world attached, so no row is read: the default DAT_00DFDB5C");
            return DAT_00DFDB5C;
        };
        let sw = stream.try_borrow().unwrap_or_else(|_| panic!("[hibernation] Object.GetHibernationDistance (0x5CF420): the streaming world is borrowed during the binding"));
        let Ok(key) = u32::try_from(guid) else {
            println!("[hibernation] Object.GetHibernationDistance (0x5CF420): 0x{guid:X} is not a 32-bit key, so no row holds it: the default DAT_00DFDB5C");
            return DAT_00DFDB5C;
        };
        sw.hibernation_control(key).or_else(|| sw.placed_hibernation(key)).map_or(DAT_00DFDB5C, |h| f32::from(h.distance))
    }
    /// A template name resolves through the name index; one naming a placed key returns nil before
    /// the spawn worker runs (Xbox `0x82336C68`), so it takes no key. An unresolved name returns nil
    /// without a key too (INFERRED: what the lookup returns for a missing name is not decoded).
    /// Not modelled, as the engine has neither: arg6's RtAlphaAnimation removal and arg8's collision
    /// group copy.
    /// `Pg.SpawnFromCamera` (`0x5D6010`): the camera pose of the character's slot, the ground point at `distance`
    /// ([`camera_ground_point`]), its surface ([`GroundRead::surface_height`], the lent ground) `+ altitude`, then the
    /// spawn worker at that transform ([`StreamingWorld::spawn_from_camera`]). A template that names no template, or
    /// a missing pose or ground, returns nil (0) with a log line; the clear-overlap placement (`0x5D55F0`) is not
    /// ported and is logged when asked for.
    fn pg_spawn_from_camera(&mut self, spawn: &mercs2_script::CameraSpawnArgs) -> Result<u64, String> {
        use mercs2_script::SpawnTemplate;
        let template = match &spawn.template {
            SpawnTemplate::Name(n) => match self.guids.borrow().key_by_name_hash(pandemic_hash_m2(n)) {
                Some(k) if k & 0x8000_0000 != 0 => k,
                _ => {
                    println!("[spawn] Pg.SpawnFromCamera({n:?}): no template of that name → nil");
                    return Ok(0);
                }
            },
            SpawnTemplate::Guid(0) => return Ok(0),
            SpawnTemplate::Guid(g) => u32::try_from(*g).map_err(|_| format!("Pg.SpawnFromCamera: template guid {g:#x} is not a u32 key"))?,
        };
        let slot = self.camera_slot(spawn.character);
        let Some(pose) = self.camera_pose_for(spawn.character) else {
            println!("[camera] Pg.SpawnFromCamera: camera owner {slot} publishes no pose (the exe's null-record branch is not modelled); nil");
            return Ok(0);
        };
        let (x, z) = camera_ground_point(&pose, spawn.distance);
        let Some(surface) = self.lent_surface_height(x, z, "Pg.SpawnFromCamera")? else {
            return Ok(0);
        };
        let pos = [x, surface + spawn.altitude, z];
        if spawn.placement {
            println!("[unported] 0x005D55F0 Pg.SpawnFromCamera: placement sweep 0x5D55F0 (X360 0x82336528, clear-overlap) not ported; the cargo keeps the ground + altitude point {pos:?}");
        }
        if spawn.remove_alpha_animation {
            println!("[unported] 0x005E0580 Pg.SpawnFromCamera: arg 6 RtAlphaAnimation removal 0x5E0580 not ported for template 0x{template:08X}");
        }
        let stream = self.stream.clone().ok_or("Pg.SpawnFromCamera: no streaming world is attached")?;
        let (net_enabled, net_client) = {
            let net = self.net.borrow();
            (net.enabled, net.mode == NetMode::Client)
        };
        let key = stream
            .try_borrow_mut()
            .map_err(|_| "Pg.SpawnFromCamera while the streaming world is borrowed (called from inside its step)".to_string())?
            .spawn_from_camera(template, pos, spawn.net, net_enabled, net_client)?;
        let Some(key) = key else { return Ok(0) };
        let guid = u64::from(key);
        if let SpawnTemplate::Name(n) = &spawn.template {
            self.spawn_templates.insert(guid, n.clone());
        }
        Ok(guid)
    }
    /// `Pg.FindPointFromCamera` (`0x5D68E0`): the camera's ground point at `distance` (as the spawn), `+ altitude`. The
    /// angle (arg 5, the `0x823A00` rotation) and the sweep (arg 3 > 0, `0x5D55F0`) are not ported and are logged; a
    /// missing pose or ground answers `None` (nil), never an origin.
    fn pg_find_point_from_camera(&mut self, point: &mercs2_script::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
        let slot = self.camera_slot(point.handle);
        let Some(pose) = self.camera_pose_for(point.handle) else {
            println!("[camera] Pg.FindPointFromCamera: camera owner {slot} publishes no pose (the exe's null-record branch is not modelled); nil");
            return Ok(None);
        };
        if point.angle != 0.0 {
            println!("[unported] 0x00823A00 Pg.FindPointFromCamera: angle {} (0x823A00 rotation) not ported; the point is taken unrotated", point.angle);
        }
        let (x, z) = camera_ground_point(&pose, point.distance);
        let Some(surface) = self.lent_surface_height(x, z, "Pg.FindPointFromCamera")? else {
            return Ok(None);
        };
        if point.radius > 0.0 {
            println!("[unported] 0x005D55F0 Pg.FindPointFromCamera: sweep radius {} (0x5D55F0 clear-overlap) not ported; the point keeps its ground + altitude height", point.radius);
        }
        Ok(Some([x, surface + point.altitude, z]))
    }
    fn pg_spawn(&mut self, spawn: &mercs2_script::SpawnArgs) -> Result<u64, String> {
        use mercs2_script::SpawnTemplate;
        let template = match &spawn.template {
            SpawnTemplate::Name(n) => match self.guids.borrow().key_by_name_hash(pandemic_hash_m2(n)) {
                Some(k) if k & 0x8000_0000 != 0 => k,
                _ => {
                    println!("[spawn] Pg.Spawn({n:?}): no template of that name → nil");
                    return Ok(0);
                }
            },
            SpawnTemplate::Guid(g) => u32::try_from(*g).map_err(|_| format!("Pg.Spawn: template guid {g:#x} is not a u32 key"))?,
        };
        let stream = self.stream.clone().ok_or("Pg.Spawn: no streaming world is attached")?;
        let key = stream
            .try_borrow_mut()
            .map_err(|_| "Pg.Spawn while the streaming world is borrowed (called from inside its step)".to_string())?
            .spawn(template, spawn.pos, spawn.yaw, spawn.net, self.net.borrow().enabled)?;
        let Some(key) = key else { return Ok(0) };
        let guid = u64::from(key);
        if let SpawnTemplate::Name(n) = &spawn.template {
            self.spawn_templates.insert(guid, n.clone());
            // The hero character spawn (boot flow's CreatePlayerCharacter → Pg.Spawn(hero, x,y,z)).
            if !self.hero_character.is_empty() && n.eq_ignore_ascii_case(&self.hero_character) {
                // Retail character templates carry the identity label, which the spawned character inherits.
                // `CreatePlayerCharacter` immediately `Player.AttachToCharacter`s this guid, so it is what
                // `Player.GetPrimaryCharacter()` (hence `MrxUtil.GetCharacterIdentity`) returns — stamp the
                // label here so `Object.HasLabel(uChar, "mattias"|"jennifer"|"chris")` succeeds.
                if let Some(label) = hero_identity_label(&self.hero_character) {
                    self.object_add_label(guid, label);
                }
            }
        }
        Ok(guid)
    }
    fn object_set_name(&mut self, guid: u64, name: &str) {
        self.object_names.insert(guid, name.to_string());
        self.by_name.insert(name.to_string(), guid);
    }
    fn object_set_position(&mut self, guid: u64, pos: [f32; 3]) {
        self.set_transform(guid, |p, _| *p = pos);
    }
    fn object_get_position(&mut self, guid: u64) -> [f32; 3] {
        // A live entity reports its CURRENT position (a physics-moved object's), an asleep one its row.
        self.position_of(guid).unwrap_or([0.0; 3])
    }
    /// GetTransform (`FUN_00665AF0`) for `Event.Boundary`: the same position `object_get_position` reads, without
    /// the zero default, so a guid with no row is `None` as the exe's false return.
    fn boundary_transform(&self, guid: u64) -> Option<[f32; 3]> {
        self.position_of(guid)
    }
    /// `0x00620620`'s reads: the position `object_get_position` reads and the heading `Object.GetYaw` reads, in radians.
    fn minimap_objective_place(&self, guid: u64) -> Option<([f32; 3], f32)> {
        let at = self.position_of(guid)?;
        let quat = match self.transform_of(guid) {
            Some(t) => t.rotation.to_array(),
            None => u32::try_from(self.resolve_guid(guid)).ok().and_then(|key| self.guids.borrow().scene_frame(key).map(|(_, q)| q))?,
        };
        Some((at, heading(quat)))
    }
    /// `Pg.GetObjectsInArea` (`0x5D4910`): the physics owners the broadphase box query `0x404480` answers for the box
    /// `centre ± radius` on all three axes (at most 0x100, `0x404480`'s cap), whose class (vtable `+0xE0`,
    /// `LinkOwner.type_id`) is 0, 2, 3, 4, 6, 10 or 12, then the fifth argument's filter (`FUN_005f8330`): a label
    /// expression over the object's `Label` rows (its own, then its template's: [`Self::object_has_label`]), false for an
    /// object with no label at all (`0x5F8E50`, `nLabels < 1`), and for an expression the evaluator rejects or an empty one.
    fn objects_in_area(&mut self, centre: [f32; 3], radius: f32, filter: Option<&str>) -> Vec<u64> {
        const CLASSES: [i32; 7] = [0, 2, 3, 4, 6, 10, 12];
        const QUERY_CAP: usize = 0x100;
        static LENT_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Some(lent) = self.ground() else {
            if !LENT_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                println!("[unported] 0x005D4910 Pg.GetObjectsInArea: the physics owners (0x17BF888) are not lent to this pump; no owner is read, nothing is answered");
            }
            return Vec::new();
        };
        let lo = centre.map(|c| c - radius);
        let hi = centre.map(|c| c + radius);
        let owners = match lent.owners_in_box(lo, hi) {
            Ok(o) => o,
            Err(e) => {
                println!("[unported] 0x00404480 Pg.GetObjectsInArea: the broadphase box query 0x404480 failed: {e}; nothing is answered");
                return Vec::new();
            }
        };
        owners
            .into_iter()
            .take(QUERY_CAP)
            .filter(|&(_, class)| CLASSES.contains(&class))
            .map(|(key, _)| u64::from(key))
            .filter(|&g| self.passes_label_filter(g, filter))
            .collect()
    }
    /// `Pg.FastCollect*` → `0x5D3950`, once for each class in order: the class's list (`0x5D3820`; the owners whose
    /// physics is on, [`crate::havok::ClassLists`]) walked from the head. With a radius above 0 (`0xB9B690` = 0.0) an
    /// owner is left out when `GetTransform` (`0x665AF0`) answers nothing or the squared distance, summed z, x, y in
    /// single precision, is above `r*r` (`0x5D39F2` `comiss` / `ja`, so the edge and an unordered compare pass). Then
    /// the filter (`0x5F8390`). The lists are read through the handle of [`Self::attach_class_lists`], so no pump has
    /// to lend the Havok world.
    fn objects_of_class_in_sphere(&mut self, classes: &[i32], centre: [f32; 3], radius: f32, filter: Option<u64>) -> Vec<u64> {
        static NOT_ATTACHED: std::sync::Once = std::sync::Once::new();
        static NO_CLASS_8: std::sync::Once = std::sync::Once::new();
        let Some(lists) = self.class_lists.as_ref() else {
            NOT_ATTACHED.call_once(|| println!("[unported] 0x005D3820 Pg.FastCollect*: this host has no class lists attached; nothing is answered"));
            return Vec::new();
        };
        if classes.contains(&8) {
            NO_CLASS_8.call_once(|| println!("[unported] 0x00BA9880 Pg.FastCollectFlying (0x005D3CA0) walks class 8: the port builds no physics owner of this vtable (_JetPhysics), so jets are missing from the answer"));
        }
        let members: Vec<u64> = {
            let lists = lists.borrow();
            classes.iter().flat_map(|&c| lists.members(c)).map(|&g| u64::from(g)).collect()
        };
        let reach = radius * radius;
        members
            .into_iter()
            .filter(|&g| {
                radius.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
                    || self.position_of(g).is_some_and(|p| {
                        let (dx, dy, dz) = (centre[0] - p[0], centre[1] - p[1], centre[2] - p[2]);
                        ((dz * dz + dx * dx) + dy * dy).partial_cmp(&reach) != Some(std::cmp::Ordering::Greater)
                    })
            })
            .filter(|&g| filter.is_none_or(|f| self.passes_object_filter(f, g)))
            .collect()
    }
    /// The region entity's placed `LineRegion` (the streaming world's record of it). `None` without an attached
    /// streaming world, or while the entity's asset is not placed.
    fn boundary_region_shape(&self, region: u64) -> Option<mercs2_formats::lineregion::LineShape> {
        let key = u32::try_from(region).ok()?;
        let stream = self.stream.as_ref()?.borrow();
        stream.line_region_of(key).cloned()
    }
    fn boundary_region_add(&mut self, region: u64) -> Option<(mercs2_formats::lineregion::LineShape, Option<u32>)> {
        let key = u32::try_from(region).ok()?;
        let Some(stream) = self.stream.as_ref() else {
            println!("[unported] 0x02D20000 AddBoundary of region 0x{key:08X}: no streaming world holds its LineRegion record");
            return None;
        };
        match stream.borrow_mut().boundary_region(key) {
            Ok(found) => found,
            Err(e) => {
                println!("[boundary] 0x02D20000 region 0x{key:08X}: {e}");
                None
            }
        }
    }
    /// The SphereRegion row of the region's key (`0x005857E0` on the pool `0x17BDA38`, `0x649C00`): the radius. `None`
    /// without an attached streaming world, or with no row.
    fn boundary_sphere_radius(&self, region: u64) -> Option<f32> {
        let key = u32::try_from(region).ok()?;
        let stream = self.stream.as_ref()?.borrow();
        stream.sphere_radius(key)
    }
    /// The CircleRegion row of the region's key (`0x005857E0` on the pool `0x17BDC18`): the radius, as
    /// [`Self::boundary_sphere_radius`].
    fn boundary_circle_radius(&self, region: u64) -> Option<f32> {
        let key = u32::try_from(region).ok()?;
        let stream = self.stream.as_ref()?.borrow();
        stream.circle_radius(key)
    }
    /// The LineRegion row of the region's key (`0x005857E0` on the pool `0x17BDC68`): its word, the asset's name hash.
    /// `None` without an attached streaming world, or with no row.
    fn boundary_line_row(&self, region: u64) -> Option<u32> {
        let key = u32::try_from(region).ok()?;
        let stream = self.stream.as_ref()?.borrow();
        stream.line_region_word(key)
    }
    /// The class lookup `0x0045F050` of a LineRegion word: the `lineregion` asset, placed when loaded. `None` without an
    /// attached streaming world, or while the asset is not loaded.
    fn boundary_line_asset(&self, word: u32) -> Option<mercs2_formats::lineregion::LineShape> {
        let stream = self.stream.as_ref()?.borrow();
        stream.line_asset(word).cloned()
    }
    // ===== The player concern → `mercs2_player`. =====
    //
    // These two accessors replace 21 bespoke overrides. Three of the old ones encoded behaviour the
    // code map contradicts and which is now deliberately gone:
    //   * the 1-billion cash clamp — a **Lua** soft-clamp in `MrxPmc.AddCashQty`, not native, and
    //     `mrxpmc.lua:474,538` bypass it;
    //   * clamping fuel to capacity — `mrxpmc.lua:114-115`'s job, not the engine's;
    //   * `player_any_character` returning the hero — retail pushes a constant sentinel and lets
    //     `Object.*`/`Human.*` resolve it.
    fn player_world(&mut self) -> Option<std::cell::RefMut<'_, mercs2_player::PlayerWorld>> {
        Some(self.player.borrow_mut())
    }
    fn player_world_ref(&self) -> Option<std::cell::Ref<'_, mercs2_player::PlayerWorld>> {
        Some(self.player.borrow())
    }

    fn winch_state(&self, guid: u64) -> Option<&'static str> {
        let w = self.winches.as_ref()?.borrow();
        w.owners.get(&u32::try_from(self.resolve_guid(guid)).ok()?).map(|o| o.state_name())
    }
    fn winch_set_state(&mut self, guid: u64, name: &str) {
        let Some(winches) = self.winches.clone() else { return };
        let Ok(key) = u32::try_from(self.resolve_guid(guid)) else { return };
        let mut w = winches.borrow_mut();
        if let Some(o) = w.owners.get_mut(&key) {
            if !o.set_state_named(mercs2_formats::hash::pandemic_hash_m2(name)) {
                println!("[winch] Object.SetWinchState(0x{key:08X}, \"{name}\"): not one of the four states (0x5D2350 changes nothing)");
            }
        }
    }
    fn winch_cargo(&self, guid: u64) -> Option<u64> {
        let w = self.winches.as_ref()?.borrow();
        w.owners.get(&u32::try_from(self.resolve_guid(guid)).ok()?).map(|o| u64::from(o.cargo)).filter(|&c| c != 0)
    }
    fn winched_by(&self, guid: u64) -> Option<u64> {
        let w = self.winches.as_ref()?.borrow();
        w.winched_by(u32::try_from(self.resolve_guid(guid)).ok()?).map(u64::from)
    }
    /// `Object.AttachCargoToWinch` (`0x5D1FE0`) on the lent Havok world ([`crate::havok::HavokGame::winch_attach`]): the
    /// cargo's GetTransform (`0x665AF0`: its live entity's, else its SceneObject row's), and the cargo's SetTransform
    /// (`0x6658B0`) to where the binding put it.
    fn winch_attach(&mut self, cargo: u64, owner: u64) {
        let (Ok(c), Ok(o)) = (u32::try_from(self.resolve_guid(cargo)), u32::try_from(self.resolve_guid(owner))) else { return };
        let Some(p) = self.havok_lent else {
            println!("[unported] 0x005D1FE0 Object.AttachCargoToWinch(0x{c:08X}, 0x{o:08X}): no Havok world is lent to this pump; nothing is attached");
            return;
        };
        let at = match self.transform_of(cargo) {
            Some(t) => Some((t.translation, t.rotation)),
            None => self.guids.borrow().scene_frame(c).map(|(pos, q)| (mercs2_core::glam::Vec3::from(pos), mercs2_core::glam::Quat::from_array(q))),
        };
        // SAFETY: see [`Self::lend_havok`]; the pointer is live while it is set and nothing else uses it during this call.
        let lent = unsafe { &mut *p };
        match lent.havok_game.winch_attach(lent.havok, c, o, at) {
            Ok(Some(to)) => self.set_transform(cargo, |pos, _| *pos = to.to_array()),
            Ok(None) => {}
            Err(e) => println!("[winch] Object.AttachCargoToWinch(0x{c:08X}, 0x{o:08X}): {e}"),
        }
    }
    /// `Object.DetachCargoFromWinch` (`0x5D21C0`) on the lent Havok world.
    fn winch_detach(&mut self, owner: u64) {
        let Ok(o) = u32::try_from(self.resolve_guid(owner)) else { return };
        let Some(p) = self.havok_lent else {
            println!("[unported] 0x005D21C0 Object.DetachCargoFromWinch(0x{o:08X}): no Havok world is lent to this pump; nothing is detached");
            return;
        };
        // SAFETY: see [`Self::lend_havok`].
        let lent = unsafe { &mut *p };
        if let Err(e) = lent.havok_game.winch_detach(lent.havok, o) {
            println!("[winch] Object.DetachCargoFromWinch(0x{o:08X}): {e}");
        }
    }

    /// `Object.SetYaw` (`0x5CD6A0`): the yaw is degrees (`× [0xBEAB18]` = π/180), then SetTransform.
    fn object_set_yaw(&mut self, guid: u64, yaw: f32) {
        let q = mercs2_core::glam::Quat::from_rotation_y(yaw.to_radians()).to_array();
        self.set_transform(guid, |_, r| *r = q);
    }
    /// `Object.SetTransformToObject` (`0x005CD1F0`). A hardpoint is read by `0x006886A0` on the target's model instance
    /// ([`crate::game_world::StreamingWorld::instance_hardpoint`], `HardpointLookup::FindTransforms`): its matrix's row 3
    /// is the position and `0x8231D0` ([`mercs2_core::d3dx::matrix_to_quaternion`]) the rotation. Without a found
    /// hardpoint, the target's own transform as `0x00665AF0` gives it ([`crate::link_tree::LinkFrame::get_transform`] on the
    /// record and the SceneObject row, as [`crate::game_world::StreamingWorld::get_transform`] reads them). A lookup this
    /// host cannot make (no streaming world, it is borrowed, the reader errs) is logged and writes nothing: it is not a
    /// hardpoint that is missing.
    fn object_set_transform_to_object(&mut self, object: u64, target: u64, hardpoint: u32) -> bool {
        let (Ok(o), Ok(t)) = (u32::try_from(self.resolve_guid(object)), u32::try_from(self.resolve_guid(target))) else { return false };
        let has_instance = self.guids.borrow().runtime_scene(t).is_some_and(|r| r.model_instance != 0);
        let found = if hardpoint == 0 || !has_instance {
            None
        } else {
            let Some(stream) = self.stream.as_ref() else {
                println!("[unported] 0x006886A0 (hardpoint 0x{hardpoint:08X}) for Object.SetTransformToObject(0x{o:08X}, 0x{t:08X}): no streaming world is attached; nothing is moved");
                return false;
            };
            let Ok(mut stream) = stream.try_borrow_mut() else {
                println!("[unported] 0x006886A0 (hardpoint 0x{hardpoint:08X}) for Object.SetTransformToObject(0x{o:08X}, 0x{t:08X}): the streaming world is borrowed; nothing is moved");
                return false;
            };
            match stream.instance_hardpoint(crate::game_world::HardpointLookup::FindTransforms, t, hardpoint) {
                Ok(m) => m,
                Err(e) => {
                    println!("[unported] 0x006886A0 (hardpoint 0x{hardpoint:08X}) for Object.SetTransformToObject(0x{o:08X}, 0x{t:08X}): {e}; nothing is moved");
                    return false;
                }
            }
        };
        let at = match found {
            Some(m) => ([m[12], m[13], m[14]], mercs2_core::d3dx::matrix_to_quaternion(&m)),
            None => {
                let guids = self.guids.borrow();
                let row = guids.scene(t).and_then(|row| guids.scene_rotation(t).map(|rot| (row.pos, rot)));
                match crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(t), row) {
                    Some(f) => (f.pos, f.quat),
                    None => return false,
                }
            }
        };
        if self.guids.borrow().scene(o).is_none() {
            println!("[unported] 0x0063D9C0 Object.SetTransformToObject(0x{o:08X}, 0x{t:08X}): the object has no SceneObject row and none is added: no listener hears this write");
        }
        self.set_transform(object, |p, q| {
            *p = at.0;
            *q = at.1;
        });
        true
    }
    /// `Object.GetYaw` (`0x5CC4E0`): the heading of the object's rotation in degrees (`× [0xBEAB1C]` =
    /// 180/π), by `0x823BC0`: `atan2(2(xz + yw)/n, 2(z² + w²)/n − 1)` over the quaternion `(x, y, z, w)`
    /// with `n` its squared length, the direction its +Z points in the ground plane. The rotation is
    /// GetTransform's (`FUN_00665AF0`, `0x5CC55C`): a live entity answers from its `Transform`, an unrealized
    /// one from its SceneObject row through `FUN_00434F80` (`0x665B8C`), the stored i16s read back
    /// ([`GuidMap::scene_frame`]). Neither: `None`, GetTransform's false (`0x005CC563` → `0x005CC5B0`, nil).
    fn object_get_yaw(&mut self, guid: u64) -> Option<f32> {
        let quat = match self.transform_of(guid) {
            Some(t) => t.rotation.to_array(),
            None => u32::try_from(self.resolve_guid(guid)).ok().and_then(|key| self.guids.borrow().scene_frame(key).map(|(_, q)| q))?,
        };
        Some(yaw_degrees(quat))
    }
    fn teleport_hero(&mut self, pos: [f32; 3]) {
        let hero = self.local_character().expect("teleport_hero: no local player controls a character");
        self.set_transform(hero, |p, _| *p = pos);
    }

    // ===== Sound / music → the live `crate::audio::AudioEngine` (the fleet audio system, wired in). =====
    fn sound_cue(&mut self, emitter: u64, cue: &str) -> u64 {
        // The cue plays on the emitter object's record, whose emitter starts at the object's live
        // position and follows it every frame (`update_sound_emitters`); object 0 plays 2D.
        // Unknown cue (no sounddb / not found) returns 0 → Lua nil, faithful to the exe. A chain that
        // does not resolve, or a voice the pool refuses, returns 0 as it did before cue playback; a cue
        // the engine refuses to play (an automation record it cannot evaluate, a filter scan reaching
        // past the cue's events, or such a child cue) is a hard error.
        let object = if emitter == 0 { 0 } else { self.resolve_guid(emitter) };
        let position = if object == 0 { None } else { self.position_of(object).map(Into::into) };
        let mut audio = self.audio.borrow_mut();
        let hash = audio.cue_hash(cue);
        match audio.cue_sound_on_object(object, position, hash) {
            Ok(h) => u64::from(h.0),
            Err(CueError::Unknown(_) | CueError::Resolve(_) | CueError::Outranked) => 0,
            Err(e @ (CueError::Automation(_) | CueError::FilterScan { .. } | CueError::Child { .. })) => {
                panic!("Sound.CueSound(\"{cue}\"): {e}")
            }
        }
    }
    fn sound_cue_ambience(&mut self, cue: &str) -> u64 {
        // `Sound.CueAmbience` (`0x005E30F0` → `0x0059FAF0`, `0x006085D0`) is not ported: no ambience starts.
        let mut audio = self.audio.borrow_mut();
        let hash = audio.cue_hash(cue);
        audio.note_unplayed(hash, "Sound.CueAmbience (0x005E30F0) is not ported; stream audio");
        0
    }
    fn sound_stop(&mut self, cue: u64) {
        self.audio.borrow_mut().stop_sound(CueHandle(cue as u32));
    }
    fn sound_pause(&mut self, cue: u64) {
        self.audio.borrow_mut().pause_sound(CueHandle(cue as u32));
    }
    fn sound_stop_all(&mut self) {
        self.audio.borrow_mut().stop_and_flush_all_sounds();
    }
    fn sound_lock_listener(&mut self, lock: bool) {
        self.audio.borrow_mut().lock_listener_position(lock);
    }
    fn sound_audio_dir(&self) -> String {
        self.audio.borrow().get_audio_dir().to_string()
    }
    fn sound_open_stream_file(&mut self, path: &str, alias: &str) {
        // A file that does not open stops the game with its name and alias; retail stores the failed
        // handle and its stream worker retries the read without end.
        if let Err(e) = self.audio.borrow_mut().open_stream_file(path, alias) {
            panic!("Sound.OpenStreamFile: {e}");
        }
    }
    fn sound_close_stream_file(&mut self, name: &str) {
        self.audio.borrow_mut().close_stream_file(name);
    }
    fn sound_set_master_volume(&mut self, vol: f32) {
        self.audio.borrow_mut().set_master_volume(vol, 0.0);
    }
    fn sound_transition_music(&mut self, state: &str) -> bool {
        self.audio.borrow_mut().transition_music(state)
    }
    fn sound_add_faction_music(&mut self, name: &str) -> Result<(), String> {
        self.audio.borrow_mut().add_faction_music(name).map_err(|e| e.to_string())
    }
    fn sound_add_music_state(&mut self, name: &str, args: mercs2_script::MusicStateArgs) -> Result<(), String> {
        let params = mercs2_audio::music::MusicStateParams {
            p1: args.p1,
            p2: args.p2,
            p3: args.p3,
            p4: args.p4,
            p5: args.p5,
            p6: args.p6,
        };
        self.audio.borrow_mut().add_music_state(name, params).map_err(|e| e.to_string())
    }
    fn sound_add_music_transition(&mut self, from: &str, to: &str, a: f32, b: i32, c: i32) -> Result<(), String> {
        self.audio.borrow_mut().add_music_transition(from, to, a, b, c).map_err(|e| e.to_string())
    }
    fn sound_bind_music_cue(&mut self, cue: &str, state: &str) -> Result<(), String> {
        self.audio.borrow_mut().bind_music_cue(cue, state).map_err(|e| e.to_string())
    }
    fn sound_clear_music_cues(&mut self, state: &str) {
        self.audio.borrow_mut().clear_music_cues(state);
    }
    fn sound_set_faction_music(&mut self, name: &str) {
        self.audio.borrow_mut().music.set_faction_music(name);
    }
    fn sound_activate_faction_region_music(&mut self) {
        self.audio.borrow_mut().music.activate_faction_region();
    }
    fn sound_set_root_faction_region_music(&mut self, name: &str) {
        self.audio.borrow_mut().music.set_root_faction_region(name);
    }
    fn sound_lock_faction_music(&mut self, lock: bool) {
        self.audio.borrow_mut().music.lock_faction_music(lock);
    }
    fn sound_is_faction_locked_music(&self) -> bool {
        self.audio.borrow().music.is_faction_locked()
    }
    fn sound_is_action_level_locked_music(&self) -> bool {
        self.audio.borrow().music.is_action_level_locked()
    }
    fn sound_lock_action_level_music(&mut self, lock: bool) {
        self.audio.borrow_mut().music.lock_action_level_music(lock);
    }
    fn sound_set_action_levels_music(&mut self, levels: [f32; 4]) {
        self.audio.borrow_mut().music.set_action_levels(levels);
    }
    fn sound_set_hostility_decay_rate_music(&mut self, rate: f32) {
        self.audio.borrow_mut().music.set_hostility_decay_rate(rate);
    }
    fn sound_set_action_thresholds_music(&mut self, state: &str, t0: f32, t1: f32) {
        self.audio.borrow_mut().music.set_action_thresholds(state, t0, t1);
    }
    fn sound_set_hijack_music(&mut self, success: &str, resume: &str) {
        self.audio.borrow_mut().music.set_hijack_music(success, resume);
    }
    fn sound_set_source_music(&mut self, state: &str) {
        self.audio.borrow_mut().music.set_source_music(state);
    }
    fn sound_add_source_music_entry_state(&mut self, state: &str) -> Result<(), String> {
        self.audio.borrow_mut().music.add_source_music_entry_state(state).map_err(|e| e.to_string())
    }
    fn sound_clear_source_music_entry_states(&mut self) {
        self.audio.borrow_mut().music.clear_source_music_entry_states();
    }
    fn sound_set_dynamic_music(&mut self, on: bool) {
        self.audio.borrow_mut().set_dynamic_music(on);
    }
    fn sound_is_dynamic_music(&self) -> bool {
        self.audio.borrow().is_dynamic_music()
    }
    fn sound_set_category_pitch(&mut self, category: &str, pitch: f32, length: f32) {
        self.audio.borrow_mut().set_category_pitch(category, pitch, length);
    }
    fn sound_load_bank(&mut self, name: &str, wave: bool) -> bool {
        // Residency tracking is real (BankManager slots); the wave/sound distinction picks the loader.
        let mut a = self.audio.borrow_mut();
        if wave { a.load_wave_bank(name, None) } else { a.load_sound_bank(name, None) }
    }
    fn sound_unload_bank(&mut self, name: &str, wave: bool) -> bool {
        let kind = if wave { crate::audio::banks::BankKind::Wave } else { crate::audio::banks::BankKind::Sound };
        self.audio.borrow_mut().unload_bank(name, kind, None)
    }
    fn sound_bank_op_with_callback(&mut self, name: &str, wave: bool, load: bool, callback: u32) -> bool {
        let kind = if wave { crate::audio::banks::BankKind::Wave } else { crate::audio::banks::BankKind::Sound };
        let mut a = self.audio.borrow_mut();
        if load {
            a.load_bank_with_callback(name, kind, callback)
        } else {
            // `0x602880` queues the callback whether or not a slot was held.
            a.unload_bank(name, kind, Some(callback));
            true
        }
    }
    fn sound_take_bank_callbacks(&mut self) -> Vec<u32> {
        self.audio.borrow_mut().banks.drain_callbacks()
    }
    fn sound_request_ambience_bank(&mut self, name: &str) -> bool {
        self.audio.borrow_mut().request_ambience_bank(name)
    }
    fn sound_bank_loaded(&self, name: &str) -> bool {
        self.audio.borrow().bank_is_loaded(name)
    }

    // ===== AI order surface → the recovered mechanism (`crate::ai::AiWorld`). =====
    fn ai_goal(&mut self, guid: u64, goal: &str, target: u64, at: Option<[f32; 3]>, priority: mercs2_script::AiPriority<'_>) -> Option<i64> {
        let thinks = self.thinks(guid);
        let given = self.ai.borrow_mut().give_goal(guid as u32, thinks, goal, target as u32, at, goal_weight(priority));
        if given.is_none() {
            println!("[mind] Ai.Goal \"{goal}\" for 0x{guid:08X}: the goal kind of this verb is not read (0x5A6D90); refused");
        }
        given
    }
    fn ai_seat_goal(&mut self, guid: u64, vehicle: u64, role: u32, priority: mercs2_script::AiPriority<'_>) -> Option<i64> {
        let thinks = self.thinks(guid);
        Some(self.ai.borrow_mut().give_seat(guid as u32, thinks, vehicle as u32, role, goal_weight(priority)))
    }
    /// `0x5A62E0`: where he joins the path is worked out when the goal is given: at its first or last point, or at the place
    /// of it nearest to him.
    fn ai_path_goal(&mut self, guid: u64, path: u64, how: mercs2_script::AiPath, priority: mercs2_script::AiPriority<'_>) -> Option<i64> {
        use crate::ai::mind::{Along, PathEnd};
        use crate::ai::nav::{nearest_on_path, EntityTransform};
        use mercs2_core::glam::Vec3;
        let hash = mercs2_formats::hash::pandemic_hash_m2;
        let stream = self.stream()?;
        let stream = stream.try_borrow().ok()?;
        let row = self.guids.borrow().scene(path as u32).copied();
        let (Some(spline), Some(row)) = (stream.path_of(path as u32), row) else {
            println!("[mind] Ai.Goal \"PathMove\" for 0x{guid:08X}: 0x{path:08X} is no path; refused (0x5A639F)");
            return None;
        };
        let place = EntityTransform { pos: row.pos.into(), quat: row.quat };
        let last = spline.points.len().checked_sub(1)? as i32;
        let (start, at) = if how.start != 0 && how.start != hash("Nearest") {
            let end = if how.reverse { hash("First") } else { hash("Last") };
            let i = if how.start == end { last } else { 0 };
            (i, spline.points[i as usize])
        } else {
            let from = Vec3::from(self.position_of(guid)?) - place.pos;
            let from = mercs2_core::glam::Quat::from_array(place.quat).normalize().inverse() * from;
            let on = |i: usize, t: f32| Vec3::from(spline.evaluate(i as i32, t).map_or([0.0; 3], |p| p.0));
            let (i, t) = nearest_on_path(&spline.arcs, &on, from, &mut self.game_rng.borrow_mut());
            (i as i32, on(i, t).to_array())
        };
        let after = if how.mode == hash("Loop") {
            PathEnd::Loop
        } else if how.mode == hash("Bounce") {
            PathEnd::Bounce
        } else {
            PathEnd::Stop
        };
        let along = Along { start, after, reverse: how.reverse, haste: how.haste, timeout: how.timeout };
        Some(self.ai.borrow_mut().give_path(guid as u32, stream.has_ai_record(guid as u32), path as u32, place.to_world(at), along, goal_weight(priority)))
    }
    fn ai_remove_goal(&mut self, guid: u64, handle: u32) -> bool {
        let thinks = self.thinks(guid);
        self.ai.borrow_mut().take_goal(guid as u32, thinks, handle)
    }
    /// `0x5A9D69`–`0x5A9D84`: the source block `F+0x38` onto the queue. Its `+0x24` is 0 (`F+0x5C`); its `+0x28`,
    /// `F+0x60`, the binding never writes (unwritten stack, retail-defect catalog): [`BINDING_KEY2`].
    fn ai_test_drop_zone(&mut self, r: &mercs2_script::DropZoneRequest, callback: (i32, i32)) -> u32 {
        let ask = crate::ai::drop_zone::DropZoneAsk {
            location: r.location,
            search_radius: r.search_radius,
            inner_radius: r.inner_radius,
            outer_radius: r.outer_radius,
            inner_tolerance: r.inner_tolerance,
            outer_tolerance: r.outer_tolerance,
            height_max: r.height_max,
            key: 0,
            key2: BINDING_KEY2,
            water: r.water,
            no_height_restriction: r.no_height_restriction,
        };
        let queue = self.ai.borrow().drop_zones.clone();
        let serial = queue.borrow_mut().add(&ask, callback);
        serial
    }
    fn ai_enable(&mut self, guid: u64, on: bool) {
        let thinks = self.thinks(guid);
        self.ai.borrow_mut().enable(guid as u32, thinks, on);
    }
    fn ai_direct_action(&mut self, guid: u64, action_hash: u32) -> bool {
        self.ai.borrow_mut().direct_action(guid as u32, action_hash)
    }
    fn ai_set_relation(&mut self, from: u64, to: u64, value: i64) {
        self.ai.borrow_mut().set_relation(from as u32, to as u32, value as i32);
    }
    fn ai_get_relation(&self, from: u64, to: u64) -> i64 {
        let faction = |guid: u64| self.stream().and_then(|s| s.try_borrow().ok().map(|s| s.faction_of(guid as u32))).unwrap_or(0);
        i64::from(self.ai.borrow().feeling((from as u32, faction(from)), (to as u32, faction(to))))
    }
    fn ai_set_state(&mut self, guid: u64, state: &str, on: bool) -> bool {
        self.ai.borrow_mut().set_state(guid as u32, state, on);
        self.ai_states.entry(guid).or_default().set_state(state, on)
    }
    fn ai_order(&mut self, guid: u64, verb: &str) -> bool {
        self.ai.borrow_mut().order(guid as u32, verb)
    }
    /// `Ai.Deliver` (`0x5A8FF0` → `0x58F710`). The careless flag (the record's byte after the height) is kept by the
    /// exe and read by no code of `HeliDeliver` (`0x549650`); the port does not keep it.
    fn ai_deliver(&mut self, guid: u64, at: [f32; 3], height: f32, careless: bool) {
        let _ = careless;
        let thinks = self.thinks(guid);
        self.ai.borrow_mut().give_deliver(guid as u32, thinks, at, height);
    }
    fn ai_add_infraction(&mut self, _offender: u64, faction: u64, amount: i64) {
        // The exe (`0x5AB0F0`) does only this: for each of the manager's agents of the faction (`0x58DC60`), `0x575BD0` finds
        // the offender in the agent's known list (the same list as [`crate::ai::mind::Known`], key the guid; a hit needs
        // `unseen` under `[0xBBB99C]` = 0.5) and `0x56A540` adds the amount to slot 6 of the agent's record
        // ([`crate::ai::agent::Infractions::record`]), then `0x575B40` and `0x56E260` act on the agent. Not ported: the
        // gate `0x56A590` on the entry's `+0xA8` against the faction `0x58E7C0` keeps in `[0xED9C58]` (the port's
        // `Known` has no `+0xA8`), and those two calls. So the records stay at zero.
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!("[unported] 0x00575BD0 Ai.AddInfraction: the witness record of each agent (gate 0x56A590 on the known entry's +0xA8, then 0x56A540, 0x575B40, 0x56E260) is not written; Report.GetInfractions answers zeros");
        }
        self.faction.add_scripted_infraction(faction as u32, amount as i32);
    }
    fn ai_set_infraction_multiplier(&mut self, faction: u64, multiplier: i64) {
        self.faction.set_infraction_multiplier(faction as u32, multiplier as i32);
    }
    fn ai_tweak_spawners(&mut self, _target: u64, group_mask: u8, state: Option<&str>, force_respawn: bool) -> u32 {
        // Map the Lua `{SpawnerState=…}` verb to the recovered spawner state byte: "on" resumes,
        // "off"/"despawn" force-despawns (terminal state 5). Unknown/absent ⇒ no state overwrite.
        let spawner_state = state.and_then(|s| match s.to_ascii_lowercase().as_str() {
            "on" => Some(0u8),
            "off" | "despawn" | "disable" => Some(5u8),
            _ => None,
        });
        let adjust = crate::population::SpawnerAdjust {
            group_mask,
            spawner_state,
            spawn_list: None,
            force_respawn,
        };
        self.population.borrow_mut().tweak_attached_spawners(&adjust)
    }
    fn ai_set_attitude(&mut self, faction: u64, toward: u64, relation: i64) {
        // `Ai.SetAttitude`/`ChangeRelation` write the faction manager's directed relation (which emits
        // the attitude event + drives price/pursuit), mirrored into the AI matrix the perception tick reads.
        self.faction.set_relation(faction as u32, toward as u32, relation as i32);
        self.ai.borrow_mut().set_relation(faction as u32, toward as u32, relation as i32);
    }

    // ===== Vehicle hijack FSM + turret aim → `mercs2_vehicle` (held per-vehicle on the host). =====
    fn vehicle_hijack_event(&mut self, veh: u64, event: &str) -> String {
        let fsm = self.hijacks.entry(veh).or_insert_with(crate::vehicle::HijackFsm::new);
        let state = match event {
            "start" => fsm.start(),
            "tank_motion_on" => fsm.tank_motion(true),
            "tank_motion_off" => fsm.tank_motion(false),
            "success" => fsm.set_success(),
            "complete" => fsm.complete(),
            "abort" => fsm.abort(),
            "abort_done" => fsm.abort_done(),
            "cancel" => fsm.cancel(),
            other => fsm.set_state(other.strip_prefix("set:").unwrap_or(other)),
        };
        state.name().to_string()
    }
    fn vehicle_hijack_state(&self, veh: u64) -> String {
        self.hijacks.get(&veh).map(|f| f.state.name()).unwrap_or("idle").to_string()
    }
    fn vehicle_set_parts(&mut self, veh: u64, part: &str, on: bool) -> bool {
        match mercs2_formats::vehicle_part::lamp_part_id(part).or_else(|| mercs2_formats::vehicle_part::rotation_part_id(part)) {
            Some(id) => self.pending_part_switches.push((veh as u32, id, on)),
            None => {
                if self.unported_parts.insert(part.to_string()) {
                    eprintln!("[parts] Vehicle.SetParts({part:?}): not a lamp part (ids 1 to 3), whose switch `FUN_00513C00` the vehicle system owns; nothing switched");
                }
            }
        }
        mercs2_formats::vehicle_part::set_parts_name(part)
    }
    fn vehicle_set_turret(&mut self, veh: u64, pitch: Option<f32>, yaw: Option<f32>, spin: Option<bool>) {
        let aim = self.turrets.entry(veh).or_insert_with(crate::vehicle::TurretAim::new);
        if let Some(p) = pitch {
            aim.pitch = p;
        }
        if let Some(y) = yaw {
            aim.yaw = y;
        }
        if let Some(s) = spin {
            aim.rotor_spinning = s;
        }
    }

    // ===== Sys engine-config store (Set* ↔ Get* real roundtrips). =====
    fn sys_request_game_state(&mut self, state: &str) {
        // `0x5E4AF0`: while the current state is `unloading` every request is dropped, and while it is
        // `unloadshell` a request for `shell`; both still answer true.
        let current = self.play_state.as_ref().map(|(s, _, _)| pandemic_hash_m2(s));
        if current == Some(STATE_UNLOADING) || (current == Some(STATE_UNLOADSHELL) && pandemic_hash_m2(state) == STATE_SHELL) {
            return;
        }
        // Queue the requested state; the resident pump services it (fires Event.GameStateChange) so the
        // MrxState world-load chain advances (Loading → WaitForGame → GlobalEnter → … → GlobalExit).
        // The name is hashed without case (`0x005E4AF0`); `loading`'s enter shows the loading screen.
        if state.eq_ignore_ascii_case("loading") {
            self.loading_screen = Some(true);
        }
        self.pending_game_states.push(state.to_string());
    }
    /// `Sys.IsLoadingOrStreaming` (`0x005E4D40`): whether the current game state is `loading` or
    /// `waitforstreaming`, by name alone. The current state is kept in play
    /// ([`service_play_states`]); during the boot, whose states complete as they are asked for, there
    /// is none.
    fn sys_is_loading_or_streaming(&self) -> bool {
        self.play_state
            .as_ref()
            .is_some_and(|(state, _, _)| state.eq_ignore_ascii_case("loading") || state.eq_ignore_ascii_case("waitforstreaming"))
    }
    /// `0x5E4E70`: under 1e-4 (`[0xB977F8]`) 0, over 1 1, and a scale whose 5 ms step (`[0xBEAB10]`) is 1e-4 or
    /// less stores 0; `[[0x1175CDC]+0x3C]`.
    fn sys_set_time_scale(&mut self, scale: f32) {
        use mercs2_core::timestep::{DT_FLOOR, DT_MIN};
        let v = if DT_MIN <= scale {
            if scale > 1.0 {
                1.0
            } else {
                scale
            }
        } else {
            0.0
        };
        self.settings.time_scale = if v * DT_FLOOR <= DT_MIN { 0.0 } else { v };
    }
    fn sys_time_scale(&self) -> f32 {
        self.settings.time_scale
    }
    fn sys_set_level_name(&mut self, name: &str) {
        self.level = name.to_string();
    }
    fn sys_set_master_script_name(&mut self, name: &str) {
        self.settings.master_script = name.to_string();
    }
    fn sys_master_script_name(&self) -> String {
        if self.settings.master_script.is_empty() {
            self.level.clone()
        } else {
            self.settings.master_script.clone()
        }
    }
    fn sys_set_tutorials_enabled(&mut self, on: bool) {
        self.settings.tutorials_enabled = on;
    }
    fn sys_tutorials_enabled(&self) -> bool {
        self.settings.tutorials_enabled
    }
    fn sys_set_autosave_enabled(&mut self, on: bool) {
        self.settings.autosave_enabled = on;
    }
    fn sys_set_lua_save_version(&mut self, version: i64) {
        self.settings.lua_save_version = version;
    }
    fn sys_set_viewports(&mut self, n: i64) {
        self.settings.viewports = n.max(1);
    }
    fn sys_asset_request_max(&self) -> i64 {
        i64::from(self.save.asset_requests())
    }
    fn sys_set_asset_request_max(&mut self, n: i64) -> bool {
        let Ok(n) = u32::try_from(n) else {
            println!("[unported] 0x005E5366 Sys.SetAssetRequestMax({n}): a negative size is not read (0x5A22E0's signed compares; no shipped script passes one); the table is left");
            return false;
        };
        self.save.resize_asset_requests(n, 0)
    }
    fn sys_start_singleplayer(&mut self) {
        self.settings.singleplayer = true;
    }

    // ===== Object labels + ObjectFilter query registry. =====
    fn object_add_label(&mut self, guid: u64, label: &str) {
        self.object_labels.entry(guid).or_default().insert(label.to_string());
    }
    fn object_remove_label(&mut self, guid: u64, label: &str) {
        if let Some(set) = self.object_labels.get_mut(&guid) {
            set.remove(label);
        }
    }
    fn object_has_label(&self, guid: u64, label: &str) -> bool {
        // Labels are case-insensitive: the exe hashes them with `|0x20` folding (`pandemic_hash_m2`).
        if self.object_labels.get(&guid).is_some_and(|s| s.iter().any(|l| l.eq_ignore_ascii_case(label))) {
            return true;
        }
        // The exe's label answer is the entity's own `Label` rows, then its template's (`0x649440`, the
        // iterator `0x6499F0`; [`StreamingWorld::has_label`]). A world vehicle carries its labels on its
        // template, so the scripts' label tests (`ObjectInSeat` vehicle expressions) read them here. A guid
        // with no 32-bit scene key, or no streaming world, has no template.
        match (self.stream.as_ref(), u32::try_from(guid)) {
            (Some(stream), Ok(key)) => stream.borrow().has_label(key, pandemic_hash_m2(label)),
            _ => false,
        }
    }
    fn object_filter_create(&mut self) -> u64 {
        self.object_filters.create()
    }
    fn object_filter_copy(&mut self, src: u64) -> u64 {
        self.object_filters.copy(src)
    }
    fn object_filter_set_expr(&mut self, handle: u64, expr: &str) {
        if let Some(f) = self.object_filters.get_mut(handle) {
            f.expr = expr.to_string();
        }
    }
    fn object_filter_add(&mut self, handle: u64, guid: u64, exclude: bool) {
        if let Some(f) = self.object_filters.get_mut(handle) {
            f.add(guid, exclude);
        }
    }
    fn object_filter_remove(&mut self, handle: u64, guid: u64) {
        if let Some(f) = self.object_filters.get_mut(handle) {
            f.remove(guid);
        }
    }
    fn object_filter_clear(&mut self, handle: u64) {
        if let Some(f) = self.object_filters.get_mut(handle) {
            f.clear_objects();
        }
    }
    fn object_filter_use_players(&mut self, handle: u64, on: bool) {
        if let Some(f) = self.object_filters.get_mut(handle) {
            f.use_players = on;
        }
    }
    fn object_filter_objects(&self, handle: u64) -> Vec<u64> {
        self.object_filters.get(handle).map(|f| f.include.clone()).unwrap_or_default()
    }
    fn object_filter_coop_player_guid(&self, handle: u64) -> Option<u64> {
        self.object_filters.get(handle).and_then(|f| f.coop_player_guid())
    }
    fn object_filter_eval(&self, handle: u64, guid: u64) -> bool {
        match self.object_filters.get(handle) {
            Some(f) => {
                // The any-character sentinel `0xF0000000` in the set (`UsePlayers`, or `"players"`) passes every
                // player's character (`FUN_005F87F0`, its `0xF0000000` arm; decompile `ghidra/pc-v10/0x005f87f0`).
                // `UsePlayers` is kept as a flag here, so the flag stands for the set entry.
                let any_player = f.use_players
                    || f.include.contains(&mercs2_player::roster::ANY_CHARACTER_SENTINEL)
                    || f.exclude.contains(&mercs2_player::roster::ANY_CHARACTER_SENTINEL);
                if any_player && self.player_world_ref().is_some_and(|w| w.roster.by_character(guid).is_some()) {
                    return true;
                }
                // `FUN_005F87F0`'s `0xF0000001` arm (all characters) is not ported: logged once, and it passes nothing
                // by set membership.
                static ALL_CHARACTERS: std::sync::Once = std::sync::Once::new();
                if f.include.iter().chain(f.exclude.iter()).any(|&g| g == 0xF000_0001) {
                    ALL_CHARACTERS.call_once(|| {
                        eprintln!("[ObjectFilter] the all-characters sentinel 0xF0000001 is not evaluated (FUN_005F87F0 arm); it passes nothing by set")
                    });
                }
                f.matches(guid, |label| self.object_has_label(guid, label))
            }
            None => false,
        }
    }
    fn object_filter_gc(&mut self, handle: u64) {
        self.object_filters.remove(handle);
    }
    fn object_filter_live(&self, handle: u64) -> bool {
        self.object_filters.get(handle).is_some()
    }

    // ===== HUD widget tree + markers → mercs2_ui. =====
    fn hud(&mut self) -> Option<&mut crate::widgets::WidgetTree> {
        Some(&mut self.hud)
    }
    fn hud_ref(&self) -> Option<&crate::widgets::WidgetTree> {
        Some(&self.hud)
    }
    fn markers(&mut self) -> Option<&mut crate::widgets::MarkerSet> {
        Some(&mut self.markers)
    }
    fn markers_ref(&self) -> Option<&crate::widgets::MarkerSet> {
        Some(&self.markers)
    }
    fn render_state(&mut self) -> Option<&mut mercs2_core::RenderSettings> {
        Some(&mut self.render)
    }
    fn render_state_ref(&self) -> Option<&mercs2_core::RenderSettings> {
        Some(&self.render)
    }

    // ===== Cinematic camera controller. =====
    fn camera_set_yaw(&mut self, yaw: f32) { self.camera_fx.yaw = yaw; }
    fn camera_yaw(&self) -> f32 { self.camera_fx.yaw }
    fn camera_set_pitch(&mut self, pitch: f32) { self.camera_fx.pitch = pitch; }
    fn camera_pitch(&self) -> f32 { self.camera_fx.pitch }
    fn camera_set_fov(&mut self, fov: f32) { self.camera_fx.fov = fov; }
    fn camera_fov(&self) -> f32 { self.camera_fx.fov }
    fn camera_set_position(&mut self, pos: [f32; 3]) { self.camera_fx.position = pos; }
    fn camera_set_lookat(&mut self, target: [f32; 3]) { self.camera_fx.lookat = target; }
    fn camera_shake(&mut self, shake: &str, target: u64, amplitude: f32, time: f32) -> bool {
        use crate::camera_shake::id;
        let hash = pandemic_hash_m2(shake);
        // `0x5AF2D0`: the key is the target for the three Constantly ids; the position is the target's.
        let key = if matches!(hash, id::CONSTANT | id::CONSTANT_RANDOM | id::STOP) { u32::try_from(self.resolve_guid(target)).expect("a guid's key is 32 bits") } else { 0 };
        // `0x665AF0` looks the target's transform record up; `0x5AF2D0` tests its result (`0x5AF3E5`) and, with none,
        // posts nothing and returns false to Lua (`0x4B86E0`).
        let Some(pos) = self.position_of(target) else { return false };
        self.post_camera(crate::camera_shake::CameraPost { record: crate::vehicle::controls::CameraRecord { h0: 0, h1: 0, id: hash, value: amplitude }, f2: time, pos, key });
        true
    }
    fn camera_set_blending(&mut self, on: bool) { self.camera_fx.blending = on; }
    fn camera_follow(&mut self, guid: u64) { self.camera_fx.follow_guid = guid; }
    fn camera_hold(&mut self, on: bool) { self.camera_fx.held = on; }
    fn camera_set_shot(&mut self, shot: &str) { self.camera_fx.shot = shot.to_string(); }

    // ===== `Human.Inventory.*` → `mercs2_combat::inventory` over the live ECS World. =====
    //
    // This replaced a `loadouts: HashMap<u64, Vec<u64>>` shadow table on this host. The shadow could not
    // be right in kind, not just in detail: shipped Lua calls `Object.GetParent(w)`,
    // `Weapon.GetReserveAmmo(w)` and `Object.HasLabel(w, "Grenade")` on whatever `GetAllWeapons` returns,
    // so those values must be **real ECS entities** ([[ecs-world-source-of-truth-deshadow]]).
    //
    // With no world attached (bare/test hosts) every call reports the neutral answer rather than
    // silently succeeding against a side table — which is also what an unresolvable handle does in
    // retail.
    fn inventory_set_weapons(&mut self, character: u64, weapons: Vec<u64>) -> bool {
        println!(
            "[inventory] SetAllWeapons(0x{character:X}, {weapons:X?}): character entity {:?}, weapon entities {:?}",
            self.entity_of(character),
            weapons.iter().map(|&g| self.entity_of(g)).collect::<Vec<_>>()
        );
        let (Some(world), Some(ch)) = (self.world.clone(), self.entity_of(character)) else {
            return false;
        };
        let fail = |e: String| -> ! { panic!("[inventory] SetAllWeapons(0x{character:X}): {e}") };
        // The buckets (0x5BF310..0x5BF35E): each key's Equipment row (FUN_005857E0 on 0x017BCDB8, 0x5BF31B): an
        // instance key's is its entity's Equipment component (bound at its spawn or visual); a template key's
        // (bit 31 set) the template's own row. A key without a row is passed over (an instance key without an
        // entity included); TYPE 0 (`[row] == 0`, 0x5BF324) fills the primary bucket while it has room, everything
        // else the secondary one; both are 4 wide and only the first two of each reach FUN_006F8EF0
        // (0x5BF396..0x5BF3A4).
        let (mut p, mut s) = (Vec::new(), Vec::new());
        for &g in &weapons {
            let key = u32::try_from(g).unwrap_or_else(|_| fail(format!("0x5BF310: the weapon 0x{g:X} is not a 32-bit key")));
            let primary = if key & 0x8000_0000 != 0 {
                let stream = self
                    .stream
                    .as_ref()
                    .unwrap_or_else(|| fail(format!("0x5BF31B: the template 0x{key:08X}'s Equipment row is the streaming world's, and none is attached")));
                let row = stream.try_borrow().unwrap_or_else(|_| fail("0x5BF31B: the streaming world is borrowed".to_string())).template_equipment(key);
                row.map(|r| r.equipment_type == 0)
            } else {
                self.entity_of(g)
                    .and_then(|e| world.borrow().get::<&mercs2_combat::components::Equipment>(e).ok().map(|e| e.class == mercs2_combat::components::EquipmentType::Primary))
            };
            match primary {
                Some(true) if p.len() < 4 => p.push(key),
                Some(_) if s.len() < 4 => s.push(key),
                _ => {}
            }
        }
        let keys = [p.first(), p.get(1), s.first(), s.get(1)].map(|k| k.copied().unwrap_or(0));
        // FUN_006F8EF0 (0x6F8EF0..0x6F8F90): the character's GetTransform 0x665AF0 (its RuntimeSceneObject record,
        // else its SceneObject row); none returns at once (0x6F8F1F: no spawn, no apply, `al` 0). Else each key: 0
        // stays 0, a positive key is handed on, a negative (template) key is spawned through the spawn worker
        // FUN_006746D0([0x1176108], template, &xf, &out, 1, 0) at that transform (0x6F8F40..0x6F8F54; a spawn
        // that makes nothing leaves 0), then the four go to FUN_005283F0. The port spawns here, before the
        // binding's dismount (0x5BF374) and destroy (FUN_00528170), which the exe runs first: a spawned weapon has no
        // carry edge or mount for them to act on.
        let frame = {
            let guids = self.guids.borrow();
            let ck = u32::try_from(character).unwrap_or_else(|_| fail(format!("0x6F8F18: the character 0x{character:X} is not a 32-bit key")));
            let row = guids.scene(ck).map(|r| r.pos).zip(guids.scene_rotation(ck));
            crate::link_tree::LinkFrame::get_transform(guids.runtime_scene(ck), row)
        };
        let slots = frame.map(|f| {
            keys.map(|k| match k {
                0 => None,
                k if k & 0x8000_0000 == 0 => self.entity_of(u64::from(k)),
                template => {
                    let stream = self.stream.clone().unwrap_or_else(|| fail(format!("0x6F8F54: spawning the template 0x{template:08X} needs the streaming world, and none is attached")));
                    let spawned = stream
                        .try_borrow_mut()
                        .unwrap_or_else(|_| fail(format!("0x6F8F54: spawning the template 0x{template:08X}: the streaming world is borrowed")))
                        .spawn_unit(template, f.pos, f.quat, 1)
                        .unwrap_or_else(|e| fail(format!("0x6F8F54: spawning the template 0x{template:08X}: {e}")));
                    spawned.map(|key| {
                        self.entity_of(u64::from(key))
                            .unwrap_or_else(|| fail(format!("0x6F8F59: the spawn of 0x{template:08X} made 0x{key:08X}, which has no entity (its Equipment row binds one)")))
                    })
                }
            })
        });
        let mut wd = world.borrow_mut();
        let (guids, links, players, stream, queue) = (self.guids.clone(), self.links.clone(), self.player.clone(), self.stream.clone(), self.delete_queue.clone());
        let players = players.borrow();
        let mut host = ScriptLoadout {
            guids: &guids,
            events: &mut self.weapon_events,
            full_logged: &mut self.weapon_events_full_logged,
            fire_reported: &self.loadout_fire_reported,
            players: &players,
            links: &links,
            stream: stream.as_deref(),
            delete_queue: &queue,
        };
        mercs2_combat::inventory::set_all_weapons(&mut wd, &mut host, ch, slots)
            .unwrap_or_else(|e| panic!("[inventory] SetAllWeapons(0x{character:X}): {e}"))
    }
    fn inventory_weapons(&self, character: u64, exclude_flagged: bool) -> Vec<u64> {
        let (Some(world), Some(ch)) = (self.world.as_ref(), self.entity_of(character)) else {
            return Vec::new();
        };
        mercs2_combat::inventory::get_all(&world.borrow(), ch, exclude_flagged)
            .into_iter()
            .filter_map(|e| self.guid_of(e))
            .collect()
    }
    fn inventory_primary(&self, character: u64) -> u64 {
        let (Some(world), Some(ch)) = (self.world.as_ref(), self.entity_of(character)) else {
            return 0;
        };
        mercs2_combat::inventory::primary_weapon(&world.borrow(), ch)
            .and_then(|e| self.guid_of(e))
            .unwrap_or(0)
    }
    fn inventory_secondary(&self, character: u64) -> u64 {
        let (Some(world), Some(ch)) = (self.world.as_ref(), self.entity_of(character)) else {
            return 0;
        };
        mercs2_combat::inventory::secondary_weapon(&world.borrow(), ch)
            .and_then(|e| self.guid_of(e))
            .unwrap_or(0)
    }
    fn inventory_vehicle_weapon(&self, character: u64) -> u64 {
        let (Some(world), Some(ch)) = (self.world.as_ref(), self.entity_of(character)) else {
            return 0;
        };
        mercs2_combat::inventory::vehicle_weapon(&world.borrow(), ch)
            .and_then(|e| self.guid_of(e))
            .unwrap_or(0)
    }
    fn inventory_equip(&mut self, character: u64, weapon: u64) -> bool {
        let (Some(world), Some(ch), Some(w)) =
            (self.world.clone(), self.entity_of(character), self.entity_of(weapon))
        else {
            return false;
        };
        let mut wd = world.borrow_mut();
        let (guids, links, players, stream, queue) = (self.guids.clone(), self.links.clone(), self.player.clone(), self.stream.clone(), self.delete_queue.clone());
        let players = players.borrow();
        let mut host = ScriptLoadout {
            guids: &guids,
            events: &mut self.weapon_events,
            full_logged: &mut self.weapon_events_full_logged,
            fire_reported: &self.loadout_fire_reported,
            players: &players,
            links: &links,
            stream: stream.as_deref(),
            delete_queue: &queue,
        };
        mercs2_combat::inventory::equip(&mut wd, &mut host, ch, w)
            .unwrap_or_else(|e| panic!("[inventory] EquipWeapon(0x{character:X}, 0x{weapon:X}): {e}"))
    }
    fn inventory_drop(&mut self, character: u64, weapon: u64) -> bool {
        let (Some(world), Some(ch), Some(w)) =
            (self.world.clone(), self.entity_of(character), self.entity_of(weapon))
        else {
            return false;
        };
        let mut wd = world.borrow_mut();
        mercs2_combat::inventory::drop_weapon(&mut wd, ch, w)
    }
    fn inventory_destroy_all(&mut self, character: u64) {
        let (Some(world), Some(ch)) = (self.world.clone(), self.entity_of(character)) else {
            return;
        };
        // `FUN_00528170` (`0x005BF630`): each weapon detached and queued; the delete queue's consumer destroys them.
        let mut wd = world.borrow_mut();
        let (guids, links, players, stream, queue) = (self.guids.clone(), self.links.clone(), self.player.clone(), self.stream.clone(), self.delete_queue.clone());
        let players = players.borrow();
        let mut host = ScriptLoadout {
            guids: &guids,
            events: &mut self.weapon_events,
            full_logged: &mut self.weapon_events_full_logged,
            fire_reported: &self.loadout_fire_reported,
            players: &players,
            links: &links,
            stream: stream.as_deref(),
            delete_queue: &queue,
        };
        mercs2_combat::inventory::destroy_all_weapons(&mut wd, &mut host, ch)
            .unwrap_or_else(|e| panic!("[inventory] DestroyAllWeapons(0x{character:X}): {e}"));
    }
    fn inventory_reload_all(&mut self, character: u64, arg2: Option<bool>) -> Option<bool> {
        let (Some(world), Some(ch)) = (self.world.clone(), self.entity_of(character)) else {
            return None;
        };
        let mut wd = world.borrow_mut();
        mercs2_combat::inventory::reload_all(&mut wd, ch, arg2)
    }

    // ===== Weapon ammo. =====
    // A weapon with a `RuntimeWeapon` row (the fire path's) reads and writes it as the `Weapon` cfuncs do
    // (`0x5EA520` SetClipAmmo, `0x5EA5F0` GetClipAmmo, `0x5EA6B0` GetMaxClipAmmo, `0x5EA790` SetReserveAmmo, `0x5EA860`
    // GetReserveAmmo, `0x5EA930` GetMaxReserveAmmo); one without keeps the host's stand-in counters.
    fn weapon_set_ammo(&mut self, weapon: u64, clip: Option<i32>, reserve: Option<i32>) {
        if let Some((world, e)) = self.world.as_ref().zip(self.entity_of(weapon)) {
            if let Ok(mut rw) = world.borrow().get::<&mut mercs2_combat::components::RuntimeWeapon>(e) {
                // The count is read as a byte (`FUN_0059F820` / `FUN_0059F810`, 2) and stored as a word.
                if let Some(c) = clip.filter(|_| rw.flags & 3 == 0) {
                    rw.clip = c.clamp(0, 255) as u16;
                }
                if let Some(r) = reserve {
                    rw.reserve = r.clamp(0, 255) as u16;
                }
                return;
            }
        }
        let w = self.weapons.entry(weapon).or_default();
        if let Some(c) = clip {
            w.clip = c.max(0);
            w.max_clip = w.max_clip.max(w.clip);
        }
        if let Some(r) = reserve {
            w.reserve = r.max(0);
            w.max_reserve = w.max_reserve.max(w.reserve);
        }
    }
    fn weapon_clip(&self, weapon: u64) -> Option<i32> {
        if let Some(rw) = self.runtime_weapon(weapon) {
            // `0x5EA68B`: a thrown or trigger weapon answers nil.
            return (rw.flags & 3 == 0).then(|| i32::from(rw.clip));
        }
        Some(self.weapons.get(&weapon).map(|w| w.clip).unwrap_or(0))
    }
    fn weapon_reserve(&self, weapon: u64) -> i32 {
        if let Some(rw) = self.runtime_weapon(weapon) {
            return i32::from(rw.reserve);
        }
        self.weapons.get(&weapon).map(|w| w.reserve).unwrap_or(0)
    }
    fn weapon_max_clip(&self, weapon: u64) -> Option<i32> {
        if let Some(rw) = self.runtime_weapon(weapon) {
            // `0x5EA753`: a thrown or trigger weapon, or a gun without its row, answers nil.
            return match (rw.flags & 3 == 0, self.weapon_row(weapon, |s, k| s.weapon_projectile_base_row(k))) {
                (true, Some(b)) => Some(i32::from(b.clip_size)),
                _ => None,
            };
        }
        Some(self.weapons.get(&weapon).map(|w| w.max_clip).unwrap_or(WeaponState::default().max_clip))
    }
    fn weapon_max_reserve(&self, weapon: u64) -> i32 {
        if let Some(rw) = self.runtime_weapon(weapon) {
            // `0x5EA930`: a gun's `MaxAmmoReserve` (signed word `+0x1E`) and `MaxAmmoReserveModifier` (signed byte `+0x27`), a
            // thrown weapon's `WeaponThrown +0x04` and `+0x08`; when `rw+0x1C` is set the owner's `ControllerPlayer +0x08`
            // (`BrawnModifier`, `0x5EAA30..0x5EAA47`) times the modifier is added.
            let (count, modifier) = match rw.flags & 3 {
                0 => self
                    .weapon_row(weapon, |s, k| s.weapon_projectile_base_row(k))
                    .map_or((0, 0), |b| (i32::from(b.max_ammo_reserve as i16), i32::from(b.max_ammo_reserve_modifier as i8))),
                1 => self.weapon_row(weapon, |s, k| s.weapon_thrown_row(k)).map_or((0, 0), |t| (t.max_ammo_reserve as i32, t.max_ammo_reserve_modifier as i32)),
                _ => (0, 0),
            };
            let brawn = match (rw.player != 0, self.stream()) {
                (true, Some(stream)) => stream.borrow().object_controller_player(rw.owner).map_or(0, |c| c.brawn_modifier),
                _ => 0,
            };
            return count + brawn * modifier;
        }
        self.weapons.get(&weapon).map(|w| w.max_reserve).unwrap_or(WeaponState::default().max_reserve)
    }
    /// `Weapon.Reload(guid, arg2)` (`0x005EAA80`): the reload body `0x247CC20(guid, arg2)` runs only when argument 2 is
    /// given and above 0 (a missing one is the exe's bail). The body needs the weapon templates the gameplay bundle holds,
    /// so the request waits for [`GameScriptHost::take_weapon_reloads`].
    fn weapon_reload(&mut self, weapon: u64, arg2: Option<bool>) {
        if arg2 != Some(true) {
            return;
        }
        match u32::try_from(weapon) {
            Ok(key) => self.weapon_reloads.push(key),
            Err(_) => eprintln!("[weapons] Weapon.Reload(0x{weapon:X}, true): not a 32-bit key"),
        }
    }
    fn weapon_is_primary(&self, weapon: u64) -> bool {
        self.weapons.get(&weapon).map(|w| w.primary).unwrap_or(true)
    }
    fn weapon_is_designator(&self, weapon: u64) -> bool {
        self.weapons.get(&weapon).map(|w| w.designator).unwrap_or(false)
    }

    // ===== Graphics.FuelTrail. =====
    fn fire_ignite(&mut self, object: u64) {
        self.burning.insert(object);
    }
    fn fire_extinguish(&mut self, object: u64) {
        self.burning.remove(&object);
    }
    fn object_is_burning(&self, object: u64) -> bool {
        self.burning.contains(&object)
    }

    // ===== Health / damage → the live `mercs2_core::Health` component (shared with combat), with the
    // shadow HashMap as the pre-realize / no-entity fallback (like `spawns[].pos` for position). =====
    /// `Object.GetHealth`: RuntimeHealth's `cur`; for a key without one (asleep), its `Health` record (own else template),
    /// 0 when that is at or below `[0xB97EEC]` = 0.01 (`0x5CBE7D`) or when the SceneObject row's dead latch is set
    /// (`0x5CBEAE`).
    /// Nil (`None`) for a key with neither a RuntimeHealth, a `Health` record nor a shadow entry: the exe pushes nil there
    /// (`FUN_004B2A50`), where the port answered 100 before.
    fn object_health(&self, guid: u64) -> Option<f32> {
        if let Some(h) = self.health_of(guid) {
            return Some(h.cur);
        }
        if let Some(&(c, _)) = self.health.get(&guid) {
            return Some(c);
        }
        if let (Ok(key), Some(stream)) = (u32::try_from(self.resolve_guid(guid)), self.stream.as_ref()) {
            let stream = stream.borrow();
            let record = stream.health_record(key);
            if record.is_some_and(|hp| hp <= crate::game_world::DEAD_BELOW) || stream.dead_latch(key) == Some(true) {
                return Some(0.0);
            }
            if let Some(hp) = record {
                return Some(hp);
            }
        }
        None
    }
    /// `Object.GetNodeHealth` (`0x5CC120`): the `cur` (`u16` at `+6`, `0x5CC1FF`) of `node` in the object's RuntimeNodeHealth
    /// row ([`Self::node_health_row`]: the one it holds, else one made from the declared `NodeHealth` rows; none for an
    /// object with no health record). 0.0 for an object without a row (`0x5CC1EA`) and for a node the row has none of
    /// (`0x435140` answers null, `0x5CC1FD`). The exe's lookup of a node a row does not name falls to a default index byte
    /// `+0x304` that nothing in the port writes: it is taken as no node.
    fn object_node_health(&self, guid: u64, node: u32) -> f32 {
        let Some(row) = self.node_health_row(guid) else { return 0.0 };
        row.0.iter().find(|p| p.node == node).map_or(0.0, |p| f32::from(p.cur))
    }
    /// A live entity with a `Health` component, or a shadow health entry (the pre-realize fallback above).
    fn object_has_health_record(&self, guid: u64) -> bool {
        self.health_of(guid).is_some() || self.health.contains_key(&guid)
    }
    /// `0x5F12D0`'s RuntimeNodeHealth row: the one the object holds in the ECS (a kill leaves it at 0), else a full one made
    /// from its `NodeHealth` rows, its own or its template's (as `gameplay::part_health` does for a kill).
    /// An object with a health record always has a row in the exe (`0x4CFED0`), one with no entries when it declares no
    /// NodeHealth: that row answers false for every node. (The exe's two exceptions, the Health record's `+0x1A & 1` and an
    /// activation health under 0.01, are not read here.)
    fn object_part_healths(&self, guid: u64) -> Option<Vec<(u32, f32)>> {
        let row = self.node_health_row(guid)?;
        Some(row.0.iter().map(|p| (p.node, f32::from(p.cur))).collect())
    }
    /// `0x649440(guid, node)` of `0x5F1530`: the node is one of the object's NodeHealth entries, its own rows or its
    /// template's, whatever its health now.
    fn object_has_node_health(&self, guid: u64, node: u32) -> bool {
        let Ok(key) = u32::try_from(self.resolve_guid(guid)) else { return false };
        let template = self.guids.borrow().scene(key).map(|s| s.template);
        let declared = self.node_health_rows.get(&key).or_else(|| template.and_then(|t| self.node_health_rows.get(&t)));
        declared.is_some_and(|rows| rows.iter().any(|p| p.node == node))
    }
    /// `Object.SetHealth` (`0x005CBEE0`): a key with a RuntimeHealth row gets `cur` = `hp` clamped to `0..=max`; a key without
    /// one gets nothing (the exe answers nil at `FUN_004B2A50`). At full health with `hp` below it the exe calls
    /// `thunk_FUN_028D1000`, a SecuROM split stub whose effect is not read: logged once.
    fn object_set_health(&mut self, guid: u64, hp: f32) {
        static FULL_HEALTH_THUNK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        self.with_health(guid, |h| {
            if h.cur == h.max && hp < h.cur && !FULL_HEALTH_THUNK.swap(true, std::sync::atomic::Ordering::Relaxed) {
                println!("[unported] 0x028D1000 (thunk, called from Object.SetHealth 0x005CBEE0): at full health with a lower hp the exe runs it; its effect is not read");
            }
            h.cur = clamped_cur(hp, h.max);
        });
    }
    /// `Object.GetMaxHealth` (`0x005CC030`): the RuntimeHealth row's `max`; for a key without one, its `Health` record
    /// (`FUN_006654B0`, own else template, [`crate::game_world::StreamingWorld::health_record`]); nil (`None`, `FUN_004B2A50`)
    /// for a key with neither.
    fn object_max_health(&self, guid: u64) -> Option<f32> {
        if let Some(h) = self.health_of(guid) {
            return Some(h.max);
        }
        if let (Ok(key), Some(stream)) = (u32::try_from(self.resolve_guid(guid)), self.stream.as_ref()) {
            if let Some(hp) = stream.borrow().health_record(key) {
                return Some(hp);
            }
        }
        None
    }
    /// `0x5CD8C0`: a key with RuntimeHealth is alive when its `cur` is above `[0xB97EEC]` = 0.01 (`0x5CD941`); one without,
    /// asleep, by its SceneObject row: a `Health` record (own else template) at or below 0.01 answers nil (`0x5CD989`),
    /// else alive unless the row's dead latch is set (`0x5CD99E`, [`crate::game_world::StreamingWorld::dead_latch`]).
    fn object_is_alive(&self, guid: u64) -> bool {
        if let Some(h) = self.health_of(guid) {
            return h.cur > crate::game_world::DEAD_BELOW;
        }
        if let Some(&(c, _)) = self.health.get(&guid) {
            return c > 0.0;
        }
        if let (Ok(key), Some(stream)) = (u32::try_from(self.resolve_guid(guid)), self.stream.as_ref()) {
            let stream = stream.borrow();
            if let Some(dead) = stream.dead_latch(key) {
                return !stream.health_record(key).is_some_and(|hp| hp <= crate::game_world::DEAD_BELOW) && !dead;
            }
        }
        // `0x5CD8C0` finds no RuntimeHealth, Health or SceneObject row for a key the delete queue destroyed and answers
        // false (the original's IsAlive of a removed object is 0 one frame after the call).
        let resolved = self.resolve_guid(guid);
        resolved == self.hero || self.position_of(guid).is_some() || u32::try_from(resolved).is_ok_and(|k| self.guids.borrow().scene(k).is_some())
    }
    fn object_has_place(&self, guid: u64) -> bool {
        self.position_of(guid).is_some()
    }
    fn object_kill_queued(&self, guid: u64) -> bool {
        u32::try_from(guid).is_ok_and(|key| self.kill_queue.borrow().contains(&key))
    }
    /// `0x005CDEC0`: the record `{guid, 0, 0, 0, 0}` goes to the kill queue (`FUN_0042BE60`); the kill handler decides
    /// what the object is and what its death does. An object with no live entity keeps the shadow health.
    fn object_kill(&mut self, guid: u64) {
        if let (Ok(key), Some(_)) = (u32::try_from(guid), self.health_of(guid)) {
            self.kill_queue.borrow_mut().push(key);
            return;
        }
        let e = self.health.entry(guid).or_insert((DEFAULT_MAX_HEALTH, DEFAULT_MAX_HEALTH));
        e.0 = 0.0;
    }
    /// `FUN_004CF150` (`0x004CF150`), called by `Vehicle.RestoreHealth` (`0x005E99A0`) and first by `Object.Revive`: a live
    /// RuntimeHealth row gets `cur` = `max` (`0x004CF16D`–`0x004CF16F`, `FLD [EAX]` / `FSTP [EAX+4]`); a key without one gets
    /// none made. It reads and clears no SceneObject dead latch. Not ported, logged once: `FUN_005E0580` on `0x017BFBF8`
    /// (called first), `0x004D5AB0` (a SecuROM thunk, run when the row at `0x017BEFC8` has a nonzero first word, `0x004CF182`–
    /// `0x004CF18A`) and `0x004D4630` (a SecuROM thunk, run when the bucket test on the table at `0x00DF9310` passes,
    /// `0x004CF19A`–`0x004CF1CF`). Their effects are not read.
    fn restore_runtime_health(&mut self, guid: u64) {
        static UNPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !UNPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x005E0580 (on 0x017BFBF8, called first by 0x004CF150), 0x004D5AB0 (on 0x017BEFC8) and 0x004D4630 (on 0x00DF9310) are not ported; their effects are not read");
        }
        self.with_health(guid, |h| h.cur = h.max);
    }
    /// `Object.Revive` (`0x005CE170`): `FUN_004CF150` runs first ([`Self::restore_runtime_health`]); then the RuntimeHealth
    /// row's `cur` becomes `max * fraction` clamped to `0..=max`, where `fraction` is the second Lua argument as a float (the
    /// binding passes 1.0 when it is not a number: `DAT_00B9B664` = 1.0f). A key with a SceneObject row loses its dead latch
    /// (`+0x1A` bit 0, `and 0xFE`); a key without a RuntimeHealth row gets none made. Not ported, logged once: `FUN_00423D10`
    /// (called when the bucket test on the table at `0x00DF99D8` passes) and the flag branch's `thunk_FUN_024EC770`.
    fn object_revive(&mut self, guid: u64, fraction: f32) {
        static UNPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !UNPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x00423D10 (called by Object.Revive 0x005CE170 when the bucket test on 0x00DF99D8 passes) and thunk_FUN_024EC770 (when the flags at 0x00DFBD75 and 0x00DFBD78 are set) are not ported");
        }
        // The shadow a Kill left for a key with no entity goes: the exe's reads after a revive are the Health row's
        // (`0x005CBDB0`), so a key with no row answers nil, not the shadow's 0.
        self.health.remove(&guid);
        self.restore_runtime_health(guid);
        self.with_health(guid, |h| h.cur = clamped_cur(h.max * fraction, h.max));
        if let Ok(key) = u32::try_from(self.resolve_guid(guid)) {
            self.guids.borrow_mut().set_dead_latch(key, false);
        }
    }
    fn object_set_invincible(&mut self, guid: u64, on: bool, reason: Option<&str>) {
        self.set_damage_flag(guid, 1, on, reason);
    }
    fn object_set_unkillable(&mut self, guid: u64, on: bool, reason: Option<&str>) {
        self.set_damage_flag(guid, 0, on, reason);
    }
    /// `0x005CE4D0`: no reason, the invincible word is not 0; a reason, its bit is set in it (`0x005264F0`).
    fn object_get_invincible(&self, guid: u64, reason: Option<&str>) -> bool {
        let word = self.damage_flags.get(&guid).map_or(0, |w| w[1]);
        match reason {
            None => word != 0,
            Some(_) => word & damage_flag_mask(reason) != 0,
        }
    }
    /// `Object.SetInfiniteAmmo` (`0x5CE7E0`, plain-bool path `0x5CE88F`): true adds the CheatInfiniteAmmo row (`0x649180` on
    /// `0xDF9B10`, `0x5CE89D`..`0x5CE8A7`), false erases it (container vtable `+0x64`, `0x5CE8BC`). The row is the marker the weapon
    /// readers use (`0x51A2D5`, `0x520EF0`). STAND-INS: the cheat flag `[0x1175F5C]` is read as clear (`0x5CE86D`: set, the player's
    /// own guid is always added); `0x51FC40(guid)` after the add refills a character's inventory (`weapon_refill`); a key with no entity has no marker to hold (the exe
    /// keeps the row by guid) and is logged.
    fn object_set_infinite_ammo(&mut self, guid: u64, on: bool) {
        static NO_ENTITY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        static AFTER_ADD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let held = match (self.entity_of(guid), self.world.as_ref()) {
            (Some(e), Some(w)) => mercs2_combat::lua_surface::object_set_infinite_ammo(&mut w.borrow_mut(), e, on),
            _ => false,
        };
        if !held && !NO_ENTITY.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x005CE7E0 Object.SetInfiniteAmmo: 0x{guid:08X} has no entity here; the exe's row by guid has no home, nothing is held");
        }
        if on {
            // `0x5CE8AC`: `0x51FC40(guid)`; a holder of the `0x17BC228` row walks its inventory with flag 0 (`0x51FC89`..`0x51FCBC`).
            // INFERRED that a character with an inventory is that holder (the recording: the hero's 3/0 became 30/30).
            for w in self.inventory_weapons(guid, false) {
                self.weapon_refill(w, 0);
            }
            if !AFTER_ADD.swap(true, std::sync::atomic::Ordering::Relaxed) {
                println!("[unported] 0x0051FC40 Object.SetInfiniteAmmo 0x5CE7E0: 0x51FC40's owner kinds without an inventory (0x51FC55 pool [0x245D5EC], the vehicle walk 0x51FD04, the 0xDF9160 recursion) and 0x51FA60's FirstMagazine props (0x51FB10..0x51FBC3) and RWP +0x64 linked weapon (0x51FC01) are not ported");
            }
        }
    }
    /// `Object.EnablePhysics` / `DisablePhysics` (`0x5D0650`): the key's physics owner (`0x432740`: a car's, a human's)
    /// is asked for slot `+0x1C` or `+0x90` then `+0x20`; the request waits on the entity for the Havok step
    /// ([`crate::havok::HavokGame::script_physics`]). True when the key has such an owner, else nil (`0x5D06C8`).
    fn object_set_physics_enabled(&mut self, guid: u64, on: bool) -> bool {
        let (Some(e), Some(world)) = (self.entity_of(guid), self.world.as_ref()) else { return false };
        let mut w = world.borrow_mut();
        let owned = w.get::<&mercs2_physics::hkp::character::HumanPhysicsActor>(e).is_ok() || w.get::<&mercs2_vehicle::components::Vehicle>(e).is_ok();
        owned && w.insert_one(e, crate::havok::ScriptPhysics(on)).is_ok()
    }
    /// The damage call (`0x005D2BE0`, `FUN_004D2580`): the exe hands the damage to the key's physics owner through a SecuROM
    /// slot (`_DAT_02455328`, after `FUN_00432740`), which is not ported, so a key without a `Health` row takes nothing
    /// here and the exe's path answers 0 (not killed). A live entity's `Health` takes the damage as the port has always
    /// done it; the exe's writes for that case are in the slot's target and are not read.
    fn object_send_damage(&mut self, target: u64, amount: f32) -> bool {
        static OWNER_SLOT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if let Some(h) = self.health_of(target) {
            let died = (h.cur - amount) <= 0.0;
            self.with_health(target, |h| h.cur = (h.cur - amount).max(0.0));
            return died;
        }
        if !OWNER_SLOT.swap(true, std::sync::atomic::Ordering::Relaxed) {
            println!("[unported] 0x004D2580 (called by the damage call 0x005D2BE0): the physics owner's damage slot (_DAT_02455328) is not ported; a key without Health takes no damage");
        }
        false
    }

    // ===== Pg regions + alarms. =====
    fn pg_create_region(&mut self, name: &str, center: [f32; 3], radius: f32) -> u64 {
        // Re-creating a named region reuses its handle (idempotent for mission re-entry).
        let handle = *self.region_names.entry(name.to_string()).or_insert_with(|| {
            let h = self.next_region;
            self.next_region += 1;
            h
        });
        self.regions.insert(handle, (center, radius));
        handle
    }
    fn pg_alarm_set(&mut self, guid: u64, on: bool) {
        // `0x5C0360`: the word is 0 for true, 1 for false.
        self.post_alarm(guid, if on { 0 } else { 1 });
    }
    fn pg_alarm_toggle(&mut self, guid: u64) {
        // `0x5C0430`: the word is 2.
        self.post_alarm(guid, 2);
    }
    fn pg_alarm_active(&self, guid: u64) -> bool {
        self.alarms.contains(&guid)
    }

    // ===== Airstrike designators + ordnance. =====
    fn airstrike_equip_designator(&mut self, player: u64) {
        self.designators.insert(player, DESIGNATOR_CHARGES);
    }
    fn airstrike_remove_designator(&mut self, player: u64) {
        self.designators.remove(&player);
    }
    fn airstrike_refill_designator(&mut self, player: u64) {
        self.designators.insert(player, DESIGNATOR_CHARGES);
    }
    fn airstrike_designator_owner(&self) -> u64 {
        self.designators.keys().copied().min().unwrap_or(0)
    }
    fn airstrike_spawn(&mut self, kind: &str, pos: [f32; 3]) -> bool {
        self.airstrikes.push((kind.to_string(), pos));
        false
    }

    // ===== RuntimePhysicalLink 0x00DF9110 (Attach/Detach/IsAttached/GetAttachedObjects); GetParent. =====
    fn object_attach(&mut self, parent: u64, hardpoint: u32, child: u64) -> Result<Option<u64>, String> {
        let (Ok(owner), Ok(mut attached)) = (u32::try_from(parent), u32::try_from(child)) else {
            return Err(format!("Object.Attach: guid 0x{parent:X} / 0x{child:X} is not a u32 key"));
        };
        // `0x005D1176`-`0x005D11A9`: a parent that is not positive, a 0 child, or a hardpoint `0x006886A0`
        // does not find push nil (`0x004B2A50`). STAND-IN: the port has no per-hardpoint rig, so every
        // hardpoint is taken as found.
        if (owner as i32) <= 0 || attached == 0 {
            return Ok(None);
        }
        let instanced = (attached as i32) < 0;
        if instanced {
            // `0x005D11AF`: a template child is instanced by `0x006746D0` at the hardpoint's world transform
            // (`0x008244D0`); below 1 → nil. STAND-IN: the hardpoint transform is the parent's position and
            // yaw (as `Object.GetHardpointPosition`'s). The instancer's two trailing 0 arguments are taken as
            // no replication request (INFERRED).
            let pos = self.position_of(parent).ok_or_else(|| format!("Object.Attach: parent 0x{owner:08X} has no position"))?;
            let yaw = self.object_get_yaw(parent).ok_or_else(|| format!("Object.Attach: parent 0x{owner:08X} has no rotation"))?;
            let stream = self.stream.clone().ok_or("Object.Attach: a template child needs the streaming world")?;
            let key = stream
                .try_borrow_mut()
                .map_err(|_| "Object.Attach while the streaming world is borrowed".to_string())?
                .spawn(attached, pos, yaw, false, self.net.borrow().enabled)?;
            match key {
                Some(k) if (k as i32) >= 1 => attached = k,
                _ => return Ok(None),
            }
        }
        // `0x005D121A`: FUN_00649180(&0xDF9110, parent, child, sub-key = child, {hardpoint, child, identity}),
        // which runs the container's add listeners on a new row and its update listeners on one the parent
        // already has (`StreamingWorld::physical_link_insert`).
        let record = if instanced {
            mercs2_core::LinkRecord::attached_instance_at(hardpoint, attached)
        } else {
            mercs2_core::LinkRecord::attached_at(hardpoint, attached)
        };
        match self.stream.clone() {
            Some(stream) => stream
                .try_borrow_mut()
                .map_err(|_| "Object.Attach while the streaming world is borrowed".to_string())?
                .physical_link_insert(owner, attached, attached, record)?,
            None => {
                // Without the streaming world the listeners are answered only when neither key has a
                // SceneObject row: `0x4FD4C0` then finds neither (`0x4FD4EA` / `0x4FD4EE`), `0x5182C0` returns
                // at the child's missing row, and `0x4FD540`'s queue is not ported. Any other case needs the
                // executor's grid and activation queue.
                let gm = self.guids.borrow();
                if gm.scene(owner).is_some() || gm.scene(attached).is_some() {
                    return Err(format!(
                        "Object.Attach(0x{owner:08X}, 0x{attached:08X}): the RuntimePhysicalLink add listeners (0x4FD4C0, 0x5182C0) need the streaming world"
                    ));
                }
                drop(gm);
                self.links.borrow_mut().insert(owner, attached, attached, record);
            }
        }
        Ok(Some(u64::from(attached)))
    }
    fn object_detach(&mut self, parent: u64, child: u64) -> Result<Option<bool>, String> {
        let (Ok(owner), Ok(attached)) = (u32::try_from(parent), u32::try_from(child)) else {
            return Err(format!("Object.Detach: guid 0x{parent:X} / 0x{child:X} is not a u32 key"));
        };
        // `0x005D1310`: the child's owner (0 for none) against the parent; a mismatch pushes nil (`0x004B2A50`).
        if self.links.borrow().owner_of(attached).unwrap_or(0) != owner {
            return Ok(None);
        }
        // The erase runs the container's remove listeners (`StreamingWorld::physical_link_remove`).
        match self.stream.clone() {
            Some(stream) => {
                stream
                    .try_borrow_mut()
                    .map_err(|_| "Object.Detach while the streaming world is borrowed".to_string())?
                    .physical_link_remove(owner, attached)?;
            }
            None => {
                // Without the streaming world the remove listener `0x5181E0` is answered only for a child without
                // a SceneObject row (`0x51820F` returns).
                if self.guids.borrow().scene(attached).is_some() {
                    return Err(format!(
                        "Object.Detach(0x{owner:08X}, 0x{attached:08X}): the RuntimePhysicalLink remove listener (0x5181E0) needs the streaming world"
                    ));
                }
                self.links.borrow_mut().remove(owner, attached)?;
            }
        }
        Ok(Some(true))
    }
    fn object_parent(&self, guid: u64) -> u64 {
        // `0x006654B6`-`0x00665589`: the SceneObject row's `+0x14`, written by the instancer `0x00673070`.
        u32::try_from(guid).ok().and_then(|k| self.guids.borrow().scene(k).map(|r| u64::from(r.template))).unwrap_or(0)
    }
    fn object_is_attached(&self, a: u64, b: u64) -> bool {
        let (Ok(a), Ok(b)) = (u32::try_from(a), u32::try_from(b)) else { return false };
        let links = self.links.borrow();
        links.owner_of(b) == Some(a) || links.owner_of(a) == Some(b)
    }
    fn object_attached_objects(&self, guid: u64) -> Vec<u64> {
        let Ok(owner) = u32::try_from(guid) else { return Vec::new() };
        self.links.borrow().attached_under(owner).into_iter().map(u64::from).collect()
    }

    // ===== VO / dialogue → the real `crate::audio::VoManager` (via the shared AudioEngine). =====
    fn vo_cue(&mut self, speaker: u64, cue: &str, priority: i64, subtitles: bool, net: bool) -> Option<mercs2_script::VoStart> {
        // The cue's `m2` hash is the line's identity: `VO.Cancel(…, cue)` addresses the same hash.
        let mut audio = self.audio.borrow_mut();
        let hash = audio.cue_hash(cue);
        let answer = audio.vo_cue(speaker, hash, crate::audio::VoPriority(priority), subtitles, net);
        let cinematic = audio.vo_cinematic_mode();
        let started = audio.vo_line().is_some_and(|l| l.playback.is_some());
        drop(audio);
        match answer {
            crate::audio::VoCue::Rejected => None,
            crate::audio::VoCue::Accepted { id, displaced } => {
                if cinematic {
                    let speaker = self.resolve_guid(speaker);
                    // The new line first cancels its speaker's lines of its priority or a later one (`0x515850`, the
                    // priorities `jl` compares), and each cancel stops the face (`0x5158C0`).
                    let own = |l: &crate::audio::VoLine| self.resolve_guid(l.speaker) == speaker && l.priority >= crate::audio::VoPriority(priority);
                    if displaced.as_ref().is_some_and(own) {
                        self.face_host().line_stopped(speaker);
                    }
                    if started {
                        self.face_host().line_started(speaker, cue);
                    }
                }
                Some(mercs2_script::VoStart { id, displaced: displaced.map(|l| l.id) })
            }
        }
    }
    fn vo_cancel(&mut self, speaker: u64, cue: &str) -> Option<u32> {
        // An empty cue name is the exe's `cue == 0`: any line of the speaker.
        let hash = if cue.is_empty() { 0 } else { pandemic_hash_m2(cue) };
        let line = self.audio.borrow_mut().vo_cancel(speaker, hash)?;
        if self.audio.borrow().vo_cinematic_mode() {
            self.face_host().line_stopped(self.resolve_guid(line.speaker));
        }
        Some(line.id)
    }
    fn vo_cancel_all(&mut self) -> Option<u32> {
        let line = self.audio.borrow_mut().vo_cancel_all()?;
        if self.audio.borrow().vo_cinematic_mode() {
            self.face_host().line_stopped(self.resolve_guid(line.speaker));
        }
        Some(line.id)
    }
    fn vo_take_ended(&mut self) -> Option<(u32, bool)> {
        self.audio.borrow_mut().vo_take_ended().map(|(id, end)| (id, end == crate::audio::VoEnd::Complete))
    }
    fn vo_set_paused(&mut self, paused: bool) {
        self.audio.borrow_mut().vo_set_paused(paused);
    }
    fn vo_set_cinematic_mode(&mut self, enable: bool) {
        self.audio.borrow_mut().vo_set_cinematic_mode(enable);
    }

    // Player identity / session / binding now live on `self.player` — see `player_world()` above.
    /// The hero *template* selection (`chris`/`mattias`/`jen`), which is a game-side choice rather than
    /// a field of the retail player or profile record, so it stays here.
    fn player_selected_character(&self) -> String {
        self.hero_character.clone()
    }

    // ===== Object identity (the `Object.SetName` names and the `Pg.Spawn` template names). =====
    fn object_name(&self, guid: u64) -> String {
        self.name_of(guid).unwrap_or("").to_string()
    }
    /// `Object.GetLocalizedName` (`0x005CC250`): the `LocalizedName` record of the object.
    fn object_localized_name(&self, guid: u64) -> Option<u32> {
        let key = u32::try_from(self.resolve_guid(guid)).ok()?;
        self.stream.as_ref()?.try_borrow().ok()?.localized_name(key)
    }
    fn object_model_name(&self, guid: u64) -> String {
        self.template_of(guid).unwrap_or("").to_string()
    }
    /// Returns the controlling player's GUID, `0` for none — **not** a predicate. See the trait docs;
    /// the shipped Lua binds the result and passes it to `Player.*`.
    fn object_is_player_controlled(&self, guid: u64) -> u64 {
        self.player.borrow().player_for_controlled_object(guid, |seat| self.vehicle_of_seat(seat))
    }
    /// `Object.IsDisguised` (`0x5CEF20`): the Players row of the guid (`0x648D80` on `0xDF9BE0`, `0x423DC0` on `0xDF9B90`)
    /// answers `[0x1176106] != 0 && [player+0x438] & 2` (`0x6ABC30`); no row answers false.
    fn object_is_disguised(&self, guid: u64) -> bool {
        let pw = self.player.borrow();
        let gate = pw.vehicle_disguise_gate();
        pw.roster.by_character(guid).is_some_and(|p| mercs2_player::disguise::state(p, gate))
    }
    /// `Object.Remove` (`0x5CDC00`), in the exe's order:
    /// - key 0 (`0x5CDCAB`): its Players relation row (`0x6CD880`) is not read: logged, nothing is removed;
    /// - the placed branch (`0x5CDCED`: `FUN_006CF4A0` true, then `FUN_004F82A0`) for a negative key, a key with bits 30..31 clear that
    ///   `0x6B2EC0` answers for ([`StreamingWorld::placed_nibble`]), a player's character (`0x6CD820`, the roster's row)
    ///   and a key the Players relation names (`0x6CD880`, [`players_relation_owner`]);
    /// - else the deferred delete queue `0x016E9778` as `{guid, 0}` (`FUN_004F2A00(guid, 0)`; with the second argument
    ///   true `FUN_004F2A30`, whose slot `0x2458DDC` is not read: the original's scene shows the same removal within one
    ///   frame for both, so it is queued the same). The frame's consumer `FUN_004F2BB0` then deactivates and destroys it.
    ///
    /// The net-key test (`0x5CDCAB`: `[0xDFBD77]` and `0x6B2E80`) is not taken: `[0xDFBD77]` is 0 in a single-player game.
    fn object_remove(&mut self, guid: u64) {
        let Ok(key) = u32::try_from(self.resolve_guid(guid)) else { return };
        if key == 0 {
            println!("[unported] 0x005CDC00 Object.Remove key 0: the Players relation row of key 0 (0x006CD880) is not read; nothing is removed");
            return;
        }
        let placed = if (key as i32) < 0 {
            true
        } else {
            let nibble = if key & 0x4000_0000 == 0 {
                match self.stream.as_ref().map(|s| s.try_borrow().map(|s| s.placed_nibble(key))) {
                    None => {
                        println!("[unported] 0x005CDC00 Object.Remove key 0x{key:08X}: no streaming world, so 0x006B2EC0 is not read; nothing is removed");
                        return;
                    }
                    Some(Ok(answer)) => answer,
                    Some(Err(_)) => {
                        println!("[unported] 0x005CDC00 Object.Remove key 0x{key:08X}: the streaming world is borrowed");
                        return;
                    }
                }
            } else {
                false
            };
            if nibble {
                true
            } else {
                let players = self.player.borrow();
                if players.roster.by_guid(u64::from(key)).is_some() {
                    true
                } else {
                    match players_relation_owner(&players, key) {
                        Ok(owner) => owner != 0,
                        Err(e) => {
                            println!("[unported] 0x005CDC00 Object.Remove key 0x{key:08X}: {e}; nothing is removed");
                            return;
                        }
                    }
                }
            }
        };
        if placed {
            // `0x5CDCED`: `FUN_006CF4A0(key)` true → `FUN_004F82A0(key)`; false → nothing is done.
            match self.stream.as_ref().map(|s| s.try_borrow_mut()) {
                None => println!("[unported] 0x005CDC00 Object.Remove placed key 0x{key:08X}: no streaming world, so 0x006CF4A0 is not read; nothing is removed"),
                Some(Ok(mut s)) => {
                    if s.placed_bit4(key) {
                        s.remove_placed(key);
                    }
                }
                Some(Err(_)) => println!("[unported] 0x005CDC00 Object.Remove placed key 0x{key:08X}: the streaming world is borrowed"),
            }
            return;
        }
        self.delete_queue.borrow_mut().push(mercs2_core::delete_queue::DeleteRecord { guid: key, bytes: [0; 4] });
    }

    /// `Object.FadeOut` (`0x5CDD40`): its fade record `{rate, 0, 1, duration, flag}` (`rate = 1/duration`, 0 for a duration of
    /// 1e-4 or less) goes on the list `0x17BFD38` with one step at dt 0 ([`crate::alpha_anim::fade_out`], the list's insert
    /// `0x532DE0`). The record's alpha is the object's `+0x19C` ([`crate::alpha_anim::RenderFades`]). With the flag the
    /// object is deleted when the duration runs out; without it the alpha goes back to 1 and the object stays.
    fn object_fade_out(&mut self, guid: u64, duration: f32, flag: bool) {
        let resolved = self.resolve_guid(guid);
        let Ok(key) = u32::try_from(resolved) else { return };
        let list = self.fade_list.clone();
        let players = self.player.borrow();
        let mut render = crate::alpha_anim::RenderFades { guids: &self.guids, queue: &self.delete_queue, stream: self.stream.as_deref(), players: &players };
        match list.try_borrow_mut() {
            Ok(mut l) => crate::alpha_anim::fade_out(&mut l, &mut render, key, duration, flag),
            Err(_) => println!("[unported] 0x005CDD40 Object.FadeOut: the RtAlphaAnimation list 0x17BFD38 is borrowed; 0x{key:08X} does not fade"),
        };
    }
    /// `Object.SetVisible` (`0x5D03B0`): the render instance of the guid (`0x649C60`) gets bit 0 of its word `+0x10` cleared or
    /// set; the answer is whether the instance exists. The original's scene (`script/object_visible`, `ws-script1c`):
    /// true for a car and a soldier, and `IsVisible` does not follow the call.
    fn object_set_visible(&mut self, guid: u64, on: bool) -> bool {
        let resolved = self.resolve_guid(guid);
        let Ok(key) = u32::try_from(resolved) else { return false };
        if !self.has_instance(resolved) {
            return false;
        }
        let Some(stream) = self.stream.clone() else { return true };
        match stream.try_borrow_mut() {
            Ok(mut s) => s.set_visible(key, on),
            Err(_) => println!("[unported] 0x005D03B0 Object.SetVisible: key 0x{key:08X}: the streaming world is borrowed"),
        }
        true
    }
    /// `Object.IsVisible` (`0x5D04C0`): false without a SceneObject row; false unless the row is awake (`+0x18 & 0x3000 ==
    /// 0x2000`); then the object's volume against the camera (`FUN_00424770` sum against `0xBEB528`), which does not read
    /// the visibility bit `SetVisible` writes (the original's scene: a hidden car in front still answers true). STAND-IN
    /// (STANDINS.md row 44): awake = the guid has an entity; the volume test is the object's position inside a cone round the
    /// camera's forward (|x| <= 1.2 z, |y| <= 0.8 z, z > 0), the exe's plane sum and bounds not read.
    fn object_is_visible(&self, guid: u64) -> bool {
        let resolved = self.resolve_guid(guid);
        if !self.has_instance(resolved) {
            return false;
        }
        let (Some(p), Some(cam)) = (self.position_of(guid), self.camera_poses[0]) else { return false };
        use mercs2_core::glam::{Quat, Vec3};
        let v = Quat::from_array(cam.quat).normalize().inverse().mul_vec3(Vec3::from(p) - Vec3::from(cam.pos));
        v.z > 0.0 && v.x.abs() <= 1.2 * v.z && v.y.abs() <= 0.8 * v.z
    }
    fn object_is_valid(&self, guid: u64) -> bool {
        let guid = self.resolve_guid(guid);
        guid == self.hero
            || self.entity_of(guid).is_some()
            || u32::try_from(guid).is_ok_and(|k| self.guids.borrow().scene(k).is_some())
    }

    // ===== Human driven state (record-then-realize, keyed by GUID). =====
    /// `Human.SetState` (`0x5BD760`): the arguments' name hashes (`0x59FB00` → `0x824270`; an absent argument or a hash of 0
    /// answers nil and sets nothing, `0x5BD7E2` / `0x5BD822` → `0x4B2A50`) go to the setter `0x68CC00` of the guid's
    /// HumanStateMachine, which the game does ([`HumanCommand::SetState`]).
    fn human_set_state(&mut self, guid: u64, stance: &str, action: &str) {
        let (stance, action) = (human_name_hash(stance), human_name_hash(action));
        if stance != 0 && action != 0 {
            let guid = self.resolve_guid(guid);
            self.human_commands.push(HumanCommand::SetState { guid, stance, action });
        }
    }
    /// `Human.DoAction` (`0x5BD260`): the action's name hash posted `{guid, hash, 0}` to the AI message ring (`0x423D10`,
    /// `0x5BD3F2`), whatever the guid; an absent or zero-hash action posts nothing (`0x5BD2E7`).
    fn human_do_action(&mut self, guid: u64, action: &str) {
        let event = human_name_hash(action);
        if event != 0 {
            let guid = self.resolve_guid(guid);
            self.human_commands.push(HumanCommand::Action { guid, event });
        }
    }
    fn human_emote(&mut self, guid: u64, name: &str, a: mercs2_script::HumanEmoteArgs) -> bool {
        let name = human_name_hash(name);
        if name == 0 {
            return false;
        }
        let guid = self.resolve_guid(guid);
        // `0x5BD602`: a guid with no HumanStateMachine answers nil.
        let has_machine = self.entity_of(guid).is_some_and(|e| self.world.as_ref().is_some_and(|w| w.borrow().get::<&mercs2_core::HumanState>(e).is_ok()));
        if !has_machine {
            return false;
        }
        let call = crate::emote::EmoteCall { name, raw: a.raw, full_body: a.full_body, looping: a.looping, keep_blend: a.keep_blend, blend: a.blend, driven: a.driven };
        self.human_commands.push(HumanCommand::Emote { guid, call });
        true
    }
    fn human_is_swimming(&self, guid: u64) -> bool {
        Self::unported_binding(0x005BDC00, "Human.IsSwimming: nothing sets the swimming flag; answers false");
        self.human_flags.get(&guid).map(|f| f.swimming).unwrap_or(false)
    }
    fn human_is_carrying(&self, guid: u64) -> bool {
        Self::unported_binding(0x005BDD10, "Human.IsCarrying: nothing sets the carrying flag; answers false");
        self.human_flags.get(&guid).map(|f| f.carrying).unwrap_or(false)
    }
    fn human_is_grappling(&self, guid: u64) -> bool {
        Self::unported_binding(0x005BDF00, "Human.IsGrappling: nothing sets the grappling flag; answers false");
        self.human_flags.get(&guid).map(|f| f.grappling).unwrap_or(false)
    }
    fn human_enable_weapons(&mut self, guid: u64, on: bool) {
        let verb = if on { "EnableWeapons" } else { "DisableWeapons" };
        let (Some(world), Some(ch)) = (self.world.clone(), self.entity_of(guid)) else {
            println!("[inventory] Human.{verb}(0x{guid:08X}): no entity for the character; nothing changes");
            return;
        };
        let done = mercs2_combat::inventory::set_weapons_enabled(&mut world.borrow_mut(), ch, on);
        // `0x0246BF0F`: without a RuntimeInventory record retail pushes nil and changes nothing.
        println!("[inventory] Human.{verb}(0x{guid:08X}): {}", if done.is_some() { "applied" } else { "no RuntimeInventory record yet; nothing changes" });
    }
    fn human_weapons_enabled(&self, guid: u64) -> bool {
        let (Some(world), Some(ch)) = (self.world.as_ref(), self.entity_of(guid)) else { return true };
        let w = world.borrow();
        w.get::<&mercs2_combat::components::RuntimeInventory>(ch).map_or(true, |i| !i.flags.locked())
    }
    fn human_set_fire_lock(&mut self, guid: u64, on: bool) {
        let (Some(world), Some(ch)) = (self.world.clone(), self.entity_of(guid)) else { return };
        let mut wd = world.borrow_mut();
        let (guids, links, players, stream, queue) = (self.guids.clone(), self.links.clone(), self.player.clone(), self.stream.clone(), self.delete_queue.clone());
        let players = players.borrow();
        let mut host = ScriptLoadout {
            guids: &guids,
            events: &mut self.weapon_events,
            full_logged: &mut self.weapon_events_full_logged,
            fire_reported: &self.loadout_fire_reported,
            players: &players,
            links: &links,
            stream: stream.as_deref(),
            delete_queue: &queue,
        };
        let released = mercs2_combat::inventory::set_fire_lock(&mut wd, ch, on, |w, weapon| {
            let key = guids.borrow().key_of(weapon).ok_or_else(|| format!("the weapon in use {weapon:?} has no key"))?;
            host.release_trigger(w, key)
        });
        if let Some(Err(e)) = released {
            println!("[inventory] SetFireLock(0x{guid:X}, {on}): 0x529D50's trigger release: {e}");
        }
    }
    fn human_knockdown(&mut self, guid: u64, duration: f32) {
        let f = self.human_flags.entry(guid).or_default();
        f.knocked_down = true;
        f.ragdoll = true;
        // `0x5BD8F5`: `movss [RTHuman + 0x38], xmm0` with the Lua argument 2, stored verbatim (`words_18[8]`).
        let (Some(e), Some(world)) = (self.entity_of(guid), self.world.as_ref()) else { return };
        let Ok(world) = world.try_borrow() else { return };
        let held = match world.get::<&mut mercs2_core::RtHuman>(e) {
            Ok(mut rt) => {
                rt.words_18[8] = duration;
                true
            }
            Err(_) => false,
        };
        if !held {
            println!("[unported] 0x005BD8F5 Human.Knockdown(0x{guid:08X}, {duration}): the human has no RTHuman record to hold the duration");
        }
        // `0x5BD94D`: the setter with (Upright, Knockdown), which the game does ([`HumanCommand::Knockdown`]).
        let guid = self.resolve_guid(guid);
        self.human_commands.push(HumanCommand::Knockdown { guid });
    }
    fn human_set_ragdoll(&mut self, guid: u64, on: bool) {
        Self::unported_binding(0x005BD9B0, "Human.SetPreemptiveRagdoll: kept in the script host; no ragdoll reads it");
        self.human_flags.entry(guid).or_default().ragdoll = on;
    }
    fn human_is_knocked_down(&self, guid: u64) -> bool {
        self.human_flags.get(&guid).map(|f| f.knocked_down).unwrap_or(false)
    }
    fn human_stop_grappling(&mut self, guid: u64) {
        self.human_flags.entry(guid).or_default().grappling = false;
    }
    fn human_drop_carried(&mut self, guid: u64) {
        self.human_flags.entry(guid).or_default().carrying = false;
    }
    fn human_set_jostle(&mut self, guid: u64, on: bool) {
        Self::unported_binding(0x005BE890, "Human.SetJostleEnabled: kept in the script host; nothing reads it");
        self.human_flags.entry(guid).or_default().jostle_enabled = on;
    }
    fn human_set_corpse_cleanup(&mut self, guid: u64, on: bool) {
        Self::unported_binding(0x005BE5F0, "Human.SetAllowCorpseCleanup: kept in the script host; nothing reads it");
        self.human_flags.entry(guid).or_default().corpse_cleanup = on;
    }
    fn human_set_weapon_drawn(&mut self, guid: u64, drawn: bool) {
        let (cfunc, verb) = if drawn { (0x005BE340, "Human.EquipWeapon") } else { (0x005BE4C0, "Human.StowWeapon") };
        Self::unported_binding(cfunc, &format!("{verb}: kept in the script host; the held weapon does not change"));
        self.human_flags.entry(guid).or_default().weapon_drawn = drawn;
    }

    // ===== Net session mode. =====
    fn net_session_start(&mut self, mode: &str, host: Option<&str>) {
        let mut net = self.net.borrow_mut();
        net.mode = match mode {
            "client" => NetMode::Client,
            "lobby" => NetMode::Lobby,
            _ => NetMode::Server,
        };
        net.active = true;
        net.multiplayer = true;
        if let Some(h) = host {
            net.host_name = h.to_string();
        }
    }
    fn net_stop(&mut self) {
        // reset in place: the streaming world holds the same state
        *self.net.borrow_mut() = NetState::default();
    }
    fn net_is_server(&self) -> bool {
        self.net.borrow().mode == NetMode::Server
    }
    fn net_is_client(&self) -> bool {
        self.net.borrow().mode == NetMode::Client
    }
    fn net_is_active(&self) -> bool {
        self.net.borrow().active
    }
    fn net_is_multiplayer(&self) -> bool {
        self.net.borrow().multiplayer
    }
    fn net_is_lobby(&self) -> bool {
        self.net.borrow().mode == NetMode::Lobby
    }
    fn net_host_name(&self) -> String {
        self.net.borrow().host_name.clone()
    }
    /// PS3 `0x005370B8` returns the installed DLC's folder, `<root>/DLC/<dir>` (`PgSysNetDownloadableContent
    /// +0xFA3D0`, read by `0x000BD630`); PC's is the level's folder under the game folder.
    fn net_dlc_mount_point(&self) -> Result<String, String> {
        Ok(mercs2_formats::dlc_mount::mount_point(&self.level))
    }

    // ===== Object state machine + emitters. =====
    fn object_sm_set_state(&mut self, guid: u64, state: &str) {
        self.object_states_sm.insert(guid, state.to_string());
    }
    fn object_sm_state(&self, guid: u64) -> String {
        self.object_states_sm.get(&guid).cloned().unwrap_or_default()
    }
    fn object_start_emitter(&mut self, guid: u64, name: &str) {
        self.emitters.entry(guid).or_default().insert(name.to_string());
    }
    fn object_stop_emitter(&mut self, guid: u64, name: &str) {
        if let Some(set) = self.emitters.get_mut(&guid) {
            set.remove(name);
        }
    }
    /// `0x5D2FA0` → `0x4D28C0(guid, node, effect)` ([`crate::game_world::StreamingWorld::start_emitter`]). Not ported there:
    /// the effect-name remap through the owner's OSMParameter row and the threshold-gated `0x48B470`
    /// (`handoff/parity/lanes/confirm/CONFIRM_c11.md`).
    fn object_start_emitter_at(&mut self, guid: u64, node: u32, effect: u32) {
        let (Some(stream), Some(world)) = (self.stream.clone(), self.world.clone()) else {
            println!("[unported] 0x004D28C0 ObjectState.StartEmitter(0x{guid:08X}): the streaming world or the ECS world is not attached");
            return;
        };
        let Ok(key) = u32::try_from(self.resolve_guid(guid)) else { return };
        let (Ok(mut stream), Ok(mut world)) = (stream.try_borrow_mut(), world.try_borrow_mut()) else {
            println!("[script] 0x004D28C0 ObjectState.StartEmitter(0x{key:08X}): the streaming world or the ECS world is borrowed: not started");
            return;
        };
        if let Err(e) = stream.start_emitter(&mut world, key, effect, node) {
            println!("[script] 0x004D28C0 ObjectState.StartEmitter(0x{key:08X}, 0x{node:08X}, 0x{effect:08X}): {e}");
        }
    }
    /// `0x5D3090` → `0x4D2AF0(guid, effect)`: each object linked under `guid` of the template named `effect` goes onto the
    /// deferred delete queue `0x016E9778` as `{key, 0, 0, 0, 2}` (`0x24644BD`, `0x4F30D0`).
    fn object_stop_emitter_of(&mut self, guid: u64, effect: u32) {
        let Some(stream) = self.stream.clone() else {
            println!("[unported] 0x004D2AF0 ObjectState.StopEmitter(0x{guid:08X}): the streaming world is not attached");
            return;
        };
        let Ok(key) = u32::try_from(self.resolve_guid(guid)) else { return };
        let Ok(stream) = stream.try_borrow() else {
            println!("[script] 0x004D2AF0 ObjectState.StopEmitter(0x{key:08X}): the streaming world is borrowed: nothing stopped");
            return;
        };
        let Ok(mut queue) = self.delete_queue.try_borrow_mut() else {
            println!("[script] 0x004D2AF0 ObjectState.StopEmitter(0x{key:08X}): the delete queue 0x016E9778 is borrowed: nothing stopped");
            return;
        };
        for child in stream.linked_of_template(key, effect) {
            queue.push(mercs2_core::delete_queue::DeleteRecord { guid: child, bytes: [0, 0, 0, 2] });
        }
    }
    fn object_emitter_active(&self, guid: u64, name: &str) -> bool {
        self.emitters.get(&guid).is_some_and(|s| s.contains(name))
    }

    // ===== Facial animation. =====
    fn face_bind_anim_set(&mut self, guid: u64, set: &str) -> bool {
        self.face_host().bind(self.resolve_guid(guid), set, true)
    }
    fn face_unbind_anim_set(&mut self, guid: u64, set: &str) -> bool {
        self.face_host().bind(self.resolve_guid(guid), set, false)
    }
    /// `Animation.PlayFaceAnim` (`0x5ADDB0`): the anim name's hash to the face component.
    fn face_play(&mut self, guid: u64, name: &str) {
        self.face_host().message(self.resolve_guid(guid), pandemic_hash_m2(name));
    }
    fn face_current(&self, guid: u64) -> String {
        self.face_host().current(self.resolve_guid(guid))
    }

    // ===== Mission report → the faction manager. =====
    fn report_init(&mut self) {
        // The faction reporter scores infractions against the PMC faction.
        self.report = Some((self.faction.pmc() as u64, 0.0));
    }
    fn report_set_delay(&mut self, seconds: f32) {
        if let Some(r) = self.report.as_mut() {
            r.1 = seconds;
        }
    }
    fn report_finish(&mut self, _success: bool) {
        // PORT ADDITION, NOT THE EXE: `Report.Completed` (`0x5E0A10` -> `0x58DA50`) changes no faction's relation; it sets
        // flags on the reporter's agent, calls `0x58DC00` (zero the records of the faction's agents) and clears the
        // reporter's entry. The relation change is the shipped script's own `ChangeRelation` in `FinishedReporting`
        // (`mrxfactionmanager.lua:1206`). Remove this when the witness path (`Ai.AddInfraction`) is ported: the record
        // it fills would then be applied twice.
        // Flushes the faction's accumulated infractions into its relation (the mood report).
        if let Some((faction, _)) = self.report.take() {
            self.faction.report(faction as u32);
        }
    }
    /// `0x5E0720`: the reporter's record is the seven `{float sum, int count}` slots of his agent (`outer + 0x1624`),
    /// found by `0x58DBB0` (the manager's agent of the guid, [`crate::ai::AiWorld::full_agent`]); without an agent the exe
    /// answers no values (`0x5E0799`-`0x5E07A4`), with one the table whatever it holds, zeros for a reporter who has
    /// witnessed nothing. The slots are written by the witness path, which is not ported: see [`Self::ai_add_infraction`].
    fn report_infractions(&self, reporter: u64) -> Option<Vec<(&'static str, [f32; 2])>> {
        let ai = self.ai.borrow();
        Some(ai.full_agent(u32::try_from(reporter).ok()?)?.infractions.table().to_vec())
    }

    // The stringly-keyed player-mode store is gone: the gates are typed fields on
    // `mercs2_player::PlayerObject` now, reached through `player_world()`.

    // ===== Seat occupancy + weapon restore. =====
    fn human_enter_seat(&mut self, human: u64, seat: u64) {
        self.human_seats.insert(human, seat);
    }
    /// `Human.ForceExitSeatNoSnap(guid)` (`0x5BD1E0`): the immediate exit `0x53AD30(guid, 0)`, no placement and no spot
    /// test ([`crate::game_world::StreamingWorld::immediate_exit_with`]); a guid in no seat does nothing.
    fn human_exit_seat(&mut self, human: u64) {
        self.human_seats.remove(&human);
        let Some(stream) = self.stream.clone() else { return };
        let Ok(r) = u32::try_from(human) else { return };
        let Ok(mut sw) = stream.try_borrow_mut() else {
            println!("[riding] 0x005BD249 Human.ForceExitSeatNoSnap({human:#x}): the streaming world is borrowed during the binding; the rider stays seated");
            return;
        };
        let Some(seat) = sw.seat_of_rider(r) else { return };
        let (veh, code) = (u64::from(sw.seat_vehicle(seat)), Self::seat_code_in(&sw, seat).to_string());
        let left = match sw.immediate_exit_with(r, false) {
            Ok(left) => left,
            Err(e) => {
                println!("[riding] 0x0053AD30 Human.ForceExitSeatNoSnap({human:#x}): {e}");
                false
            }
        };
        drop(sw);
        if left {
            self.pending_seat_events.push((human, veh, code, "x"));
        }
    }
    fn human_seat(&self, human: u64) -> u64 {
        self.human_seats.get(&human).copied().unwrap_or(0)
    }
    fn weapon_restore_ammo(&mut self, weapon: u64) {
        let w = self.weapons.entry(weapon).or_default();
        w.clip = w.max_clip;
        w.reserve = w.max_reserve;
    }
    fn sound_cmd(&mut self, verb: &str, args: Vec<String>) -> bool {
        log_binding("Sound", verb, &args);
        self.sound_cmds.push((verb.to_string(), args));
        false
    }
    fn net_event(&mut self, verb: &str, args: Vec<String>) -> bool {
        log_binding("Net", verb, &args);
        self.net_events.push((verb.to_string(), args));
        false
    }
    fn finished_shell(&self) -> bool {
        self.finished_shell
    }
    fn play_intro_movies(&self) -> bool {
        self.shell_latches.play_intro_movies
    }
    /// `Gui.OnShellLoaded` (`0x5B4C10` → `0x6153F0`): `[0x1175FBD]` has no setter in the image (only its clear at
    /// `0x615402`), so its arm is not reached; with a pad that pressed start and a sign-in, the sign-in becomes 4 and
    /// the sign-in check `0x6154B0` runs (`0x615435`), as `Gui.DoSigninCheck`'s.
    fn gui_on_shell_loaded(&mut self) {
        let l = &mut self.shell_latches;
        if l.start_pad >= 0 && l.signin != 0 {
            l.signin = 4;
            self.hud.request_signin();
        }
    }
    fn required_asset(&mut self, name: &str, kind: &str, priority: i64) -> Result<(), String> {
        log_binding("Sys", "RequiredAsset", &[name.to_string(), kind.to_string(), priority.to_string()]);
        self.required_assets.push((name.to_string(), kind.to_string(), priority));
        Ok(())
    }
    fn script_cmd(&mut self, verb: &str, args: Vec<String>) -> bool {
        // `verb` is already namespaced ("Ns.Verb"); split for a clean log line.
        let (ns, v) = verb.split_once('.').unwrap_or(("Script", verb));
        log_binding(ns, v, &args);
        let acted = match verb {
            "Gui.OnGlobalExit" => {
                self.loading_screen = Some(false);
                true
            }
            "Graphics.Camera.SetNearFar" | "Graphics.Camera.RestoreNearFar" => {
                let call = NearFarCall::parse(verb, &args).unwrap_or_else(|e| panic!("[camera] {verb}({}): {e}", args.join(", ")));
                // `0x5B06A0`/`0x5B06F0` reject a viewport of 5 or more and change nothing.
                if call.viewport < CAMERA_OWNERS {
                    self.near_far.push(call);
                }
                true
            }
            "Graphics.InitTinyGeometry" => {
                self.tiny_inits += 1;
                true
            }
            // `MrxSoundBanks` loads the music tables and the sound tables this way; they are read with the banks.
            "Pg.LoadAsset" | "Pg.UnloadAsset" => {
                if let [name, kind, ..] = args.as_slice() {
                    self.audio.borrow_mut().request_music_table(name, kind, verb == "Pg.LoadAsset");
                    let (name, kind) = (name.clone(), kind.clone());
                    self.request_sound_table(&name, &kind, verb == "Pg.LoadAsset");
                    self.face_host().load_asset(&name, &kind, verb == "Pg.LoadAsset");
                }
                true
            }
            _ => match mercs2_script::bindings::ObjectAnimation::parse(verb, &args) {
                Some(Ok(mut call)) => {
                    *call.object_mut() = self.resolve_guid(*call.object_mut());
                    self.pending_object_animations.push(call);
                    true
                }
                Some(Err(why)) => {
                    println!("[anim] {why}");
                    false
                }
                None => false,
            },
        };
        self.script_cmds.push((verb.to_string(), args));
        acted
    }
    fn options_item_changed(&mut self, item: &str) -> Result<(), String> {
        let sources = self.option_sources();
        let options = self.options.as_mut().ok_or_else(|| format!("PauseItemChanged {item:?}: no options loaded"))?;
        options.set_sources(sources);
        let reply = options.pause_item_changed(item)?;
        self.apply_options(reply);
        Ok(())
    }
    fn lti_change_shell_state(&mut self, on: bool) {
        // Off also clears the hover's highlight id `[0x1176034]` (`0x5C3764`), which the port answers as 0 already.
        if on && !self.shell_state {
            println!("[unported] 0x006270A0 ChangeShellState(true): the widgets' cursor hover test (vtable +0x44, the highlight id [0x1176034]) (owner: gui widgets)");
        }
        self.shell_state = on;
    }
    fn save_retry_positions(&mut self) {
        // Each local player (`+0x30` not -1, `+0x58` 0): his character's place by GetTransform `0x665AF0`, zeros
        // when it has none, into `+0x148..+0x150`.
        let players: Vec<(u64, u64)> = self.player_mut().roster.iter().filter(|p| p.is_local()).map(|p| (p.guid, p.character)).collect();
        for (player, character) in players {
            let at = self.position_of(character).unwrap_or([0.0; 3]);
            if let Some(p) = self.player_mut().roster.by_guid_mut(player) {
                p.retry_position = Some(at);
            }
        }
    }
    fn store_retry_save(&mut self, blob: Vec<u8>) -> bool {
        self.save.store_retry(blob)
    }
    fn save_game_profile(&mut self, name: &str) -> bool {
        // `0x5A41A8`: a profile save runs only with `[0x1175CDC]+0x63` set, through `0x5A4250` into `+0x470` and the
        // disk write `0x24EF560`; the answer is true either way unless that save fails.
        println!("[unported] 0x005A41A8 Pg.SaveGame({name:?}): the profile save (owner: profile and saves); answered true");
        true
    }
    fn load_game_source(&mut self, name: &str) -> Option<Vec<u8>> {
        // `0x5A457C`: a retry with `[0xDFBD78]` set (every single-player capture holds 1) calls `0x6C75B0([0x1176164], 1)`,
        // whose body is native `0x538E50` in the captures.
        if name.eq_ignore_ascii_case("retry") && self.net.borrow().mode == NetMode::Server {
            self.retry_revive();
        }
        match self.save.load_source(name) {
            crate::save_manager::LoadSource::Packed(save) => mercs2_formats::save_write::unpack_save_blob(&save),
            crate::save_manager::LoadSource::Raw => Some(Vec::new()),
            crate::save_manager::LoadSource::None => None,
        }
    }
    fn load_game_reset(&mut self) {
        self.load_reset();
    }
    fn load_is_retry(&self) -> bool {
        self.save.load_is_retry
    }
    fn reset_singleton_done(&mut self) {
        self.reset_singleton_done = true;
    }
    fn sys_set_skip_mission(&mut self, name: &str) {
        self.skip_mission = name.to_string();
    }
    fn sys_skip_mission(&self) -> String {
        self.skip_mission.clone()
    }
    fn net_quit_game(&mut self) {
        println!("[unported] 0x005C6D90 Net.QuitGame: the session's quit (event 5 through 0x4BDE40, drained by the session 0x6B4BB0) (owner: network)");
    }
    fn options_call(&mut self, name: &str, arg: Option<String>) -> Result<(), String> {
        let options = self.options.as_mut().ok_or_else(|| format!("LTILibName.{name}: no options loaded"))?;
        let reply = options.call(name, arg.as_deref())?;
        self.apply_options(reply);
        Ok(())
    }
    /// A guid that names no record of that name (0 included: no record has key 0) stores nothing, as
    /// in retail ([`crate::atmosphere_regions::SettingChange::NoRecord`]); the line says so.
    fn atmosphere_change_region_setting(&mut self, region: u64, setting: u32) -> Result<(), String> {
        let key = u32::try_from(region).map_err(|_| format!("ChangeLineRegionSetting: guid 0x{region:X} is not an entity key"))?;
        let outcome = self.atmosphere.borrow_mut().change_region_setting(key, setting);
        println!("[atmo] ChangeLineRegionSetting(0x{key:08X}, 0x{setting:08X}): {outcome:?}");
        Ok(())
    }
    fn atmosphere_set_immediate(&mut self, on: bool) -> Result<(), String> {
        self.atmosphere.borrow_mut().set_immediate(on);
        println!("[atmo] EnableImmediatelyChangeMode({on})");
        Ok(())
    }
    fn atmosphere_set_boundary_effect(&mut self, v: f32) -> Result<(), String> {
        self.atmosphere.borrow_mut().set_boundary_effect(v);
        Ok(())
    }
    fn atmosphere_begin(&mut self) -> Result<(), String> {
        self.atmosphere.borrow_mut().begin();
        Ok(())
    }
    fn atmosphere_end(&mut self, t: f32) -> Result<(), String> {
        self.atmosphere.borrow_mut().end(t);
        Ok(())
    }
    fn atmosphere_set(&mut self, set: mercs2_script::AtmosphereSet) -> Result<(), String> {
        self.atmosphere.borrow_mut().set(&set);
        Ok(())
    }
    fn atmosphere_value(&self, key: &str) -> Result<Option<f32>, String> {
        Ok(self.atmosphere.borrow().value(key))
    }
    fn atmosphere_is_interpolating(&self) -> Result<bool, String> {
        Ok(self.atmosphere.borrow().is_interpolating())
    }
}

/// Build a **loop-resident** `ScriptHost` bound to `host` — the persistent mission-Lua VM the game loop
/// pumps every frame (`Event.__pump`, runtime `Pg.Spawn`, `Sound.*`). Registers the engine
/// bindings against `host` and enables auto-stubbing so the game modules' load-time binding-table
/// touches (VO/Hud/Net/…) don't error. Returns `None` (with a logged reason) if the VM can't start, so
/// the boot degrades to a script-less world rather than failing.
///
/// Keystone K1 (`engine_support_inventory.md` §6.1): the host is the socket the spawn path + the Lua
/// event/timer system + audible `Sound.*` cues plug into.
pub fn resident_script_host(host: Rc<RefCell<GameScriptHost>>) -> Option<ScriptHost> {
    let roots = mercs2_script::corpus::roots();
    let sh = if roots.is_empty() { ScriptHost::bare() } else { ScriptHost::new(roots) };
    let sh = match sh {
        Ok(s) => s,
        Err(e) => {
            println!("[script] resident host init failed ({e}); world runs script-less");
            return None;
        }
    };
    // The corpus's scripts live in the blocks the base `vz.wad` puts them in: the loader reads a
    // block's scripts together and decides a release by its block. Without a `vz.wad` it has no
    // blocks, and a release to no reference is an error naming the script.
    if let Some(vz) = mercs2_formats::game_paths::vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))) {
        let vz = vz.to_string_lossy().into_owned();
        let set = crate::asset::AssetSource::open(&vz, &[])
            .and_then(|a| Ok((a.script_blocks()?, a)))
            .and_then(|(rows, a)| sh.set_script_blocks(script_blocks(rows, Rc::new(RefCell::new(a)))).map_err(|e| format!("{e:?}")));
        if let Err(e) = set {
            println!("[script] resident host: the script blocks of {vz}: {e}; world runs script-less");
            return None;
        }
    }
    bind_resident(sh, host)
}

/// The loader's blocks over `assets`: its rows, and each block's DEPS read from it.
fn script_blocks(rows: Vec<(u32, mercs2_script::ScriptBlock)>, assets: Rc<RefCell<crate::asset::AssetSource>>) -> mercs2_script::ScriptBlocks {
    mercs2_script::ScriptBlocks::new(rows, Box::new(move |block| assets.borrow_mut().script_block_deps(block)))
}

/// The level's script host over the game's own scripts: every `import` takes the module's LuaQ chunk
/// from `assets`, the level's mounted WAD stack, where the highest-ranked archive holding a script
/// wins. So the Lua a patch archive ships (`vz-patch.wad`) is the Lua that runs, as in retail, and the
/// level's master script is the script named after the level.
///
/// A global nothing defines reads nil here, as in retail: this host has no auto-stub layer. A script
/// that indexes or calls an engine name this build lacks raises; the error is logged once ([`lua_error`])
/// and the game goes on, as the exe pops a Lua error and drops it.
pub fn level_script_host(host: Rc<RefCell<GameScriptHost>>, assets: crate::asset::AssetSource) -> Result<ScriptHost, String> {
    let rows = assets.script_blocks().map_err(|e| format!("level script host: {e}"))?;
    let assets = Rc::new(RefCell::new(assets));
    host.borrow_mut().attach_sound_assets(assets.clone());
    let blocks = script_blocks(rows, assets.clone());
    let holds = assets.clone();
    let sh = ScriptHost::with_module_source(move |hash| assets.borrow_mut().script(hash)).map_err(|e| format!("level script host: {e}"))?;
    sh.set_script_blocks(blocks).map_err(|e| format!("level script host: {e}"))?;
    let cov = sh.register_engine_reported(host).map_err(|e| format!("level script host: engine bindings: {e}"))?;
    // `Pg.LoadAsset` / `Pg.UnloadAsset` hold the asset and call back ([`crate::asset_requests`]).
    crate::asset_requests::install(sh.lua(), holds).map_err(|e| format!("level script host: asset requests: {e}"))?;
    let total: usize = cov.iter().map(|c| c.required.len()).sum();
    println!("[bind] engine binding surface installed: {total} cfuncs across {} namespaces", cov.len());
    Ok(sh)
}

/// Install the engine bindings and the auto-stub tracer on a resident host.
fn bind_resident(sh: ScriptHost, host: Rc<RefCell<GameScriptHost>>) -> Option<ScriptHost> {
    use std::collections::BTreeSet;
    match sh.register_engine_reported(host) {
        Ok(cov) => {
            let ns = cov.len();
            let total: usize = cov.iter().map(|c| c.required.len()).sum();
            println!("[bind] engine binding surface installed: {total} cfuncs across {ns} namespaces (watch for [bind] lines as the game's Lua drives them)");
        }
        Err(e) => {
            println!("[script] resident register_engine failed ({e}); world runs script-less");
            return None;
        }
    }
    // Auto-stub the binding tables that game modules touch at load time (logged no-ops); the real
    // gameplay bindings (Pg.Spawn/Object.*/Event/Sound/Ai) stay live.
    let trace: Rc<RefCell<BTreeSet<String>>> = Rc::new(RefCell::new(BTreeSet::new()));
    if let Err(e) = sh.enable_autostub(trace) {
        println!("[script] resident autostub failed ({e}); world runs script-less");
        return None;
    }
    Some(sh)
}

/// The file the vendored corpus holds retail's `vz` master script in: the decompile named it by its
/// content. A host over the corpus ([`resident_script_host`]) boots this module; a host over the WADs
/// ([`level_script_host`]) boots the script named after the level.
pub const CORPUS_VZ_MASTER_SCRIPT: &str = "xQ!L";

/// Run the **real vanilla boot Lua flow** through the resident host (bisect against the pmc_bb
/// `[lua]` trace). `MrxBootstrap.Start()` (mrxbootstrap.lua:14) imports the resident modules
/// (MrxPlayer/MrxPmc/MrxState/MrxUtil/…), registers the GUI-loaded + local-player-joined callbacks, and
/// calls `MrxPlayer.Start()`. Each `Debug.Printf` in that cascade surfaces as a `[lua]` line here, so
/// this is exactly what to diff against vanilla to find the first divergence.
///
/// # Where the hero starts is decided HERE, by the master script — not by this function
///
/// `xQ!L.Init()` (`vz/xQ!L.lua:457`) ends with:
///
/// ```lua
/// _bNewSession = true
/// local bSaveGameFound = Pg.LoadGame("InitialSaveData")
/// if not bSaveGameFound then LoadSingleton(nil) end
/// _bNewSession = nil
/// ```
///
/// and `LoadSingleton` (`:626-686`) picks the start marker from whether it got a save:
///
/// | branch | start locations | meaning |
/// |---|---|---|
/// | `tSaveData == nil` (**new game**) | `GetMissionStartLocations("VzaCon001")` → `{"VzaCon001_Start1"}` | the opening contract, before the player owns the PMC |
/// | `tSaveData.tRetryLocations` set (**resume mid-contract**) | the save's checkpoint marker(s), `_bLoadIntoWorld` | resume in the world at the checkpoint; NOT the PMC (a pre-PMC / in-progress save) |
/// | `tSaveData ~= nil`, no `tRetryLocations` (**resume at hub**) | `{"Pmc_Entry1", "Pmc_Entry2"}`, `_bPmcRequired = true` | the PMC HQ entrance |
///
/// `Pg.LoadGame` answers from the save manager ([`crate::save_manager`]), which holds the boot's
/// profile save ([`GameScriptHost::set_boot_save_state`]); this function lets the branch run. It does **not** call `MrxPlayer.SetSpawnLocations` itself: doing that (with
/// `<contract>_Start1`) would overwrite the master script's answer a few lines after it is computed,
/// and every New Game would start inside the PMC interior.
///
/// `service` performs the layer requests the scripts queued on the host's registry
/// ([`crate::game_world::StreamingWorld::apply_layer_ops`]) and steps the world, and answers whether
/// the world has settled (no grid event, no pending activation —
/// [`crate::game_world::StreamingWorld::settled`]). It runs before every pump, so a layer's entities
/// and names exist by the time the pump's tracker poll fires the request's callback. The boot is not
/// idle while the world is unsettled: retail's world-ready check (`0x4BA2A7`) waits for an empty
/// activation queue.
///
/// `master` is the module the level's master script loads as: the level's own name on a host over the
/// WADs, [`CORPUS_VZ_MASTER_SCRIPT`] on a host over the corpus. Importing it runs its `Init()`, which
/// is the real boot.
///
/// A script error inside the running flow is logged and the flow goes on ([`lua_error`]); only a start that
/// leaves nothing to run ends with its message ([`boot_stop`]).
pub fn run_boot_flow(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>, character: &str, master: &str, service: &mut dyn FnMut() -> bool) {
    let mut flow = BootFlow::start(sh, host, character, master);
    flow.idle_after_seconds(BootFlow::IDLE_SECONDS, BootFlow::FRAME_DT);
    for _ in 0..(BootFlow::MAX_SECONDS / BootFlow::FRAME_DT).ceil() as usize {
        if flow.round(sh, host, BootFlow::FRAME_DT, service) {
            break;
        }
    }
    flow.finish();
}

/// The boot flow one servicing round at a time ([`run_boot_flow`] is the whole of it in one call), for
/// a caller that draws frames between rounds.
pub struct BootFlow {
    joined: bool,
    idle_rounds: u32,
    /// The rounds in a row with nothing to do after which the boot has settled.
    idle_limit: u32,
    /// The master script the level loads with.
    master: String,
    /// Whether `LevelBootstrap.LoadLevel` has been called: once `gamebootstrap`'s pass is done.
    level_requested: bool,
}

impl BootFlow {
    /// The script time [`run_boot_flow`] gives a boot before it stops servicing one that never goes
    /// idle, seconds.
    pub const MAX_SECONDS: f32 = 120.0;
    /// The script time of one frame of [`run_boot_flow`]: the exe's frame update `FUN_004C9740` runs the
    /// script pump (`FUN_005A1890` → `FUN_005EB560`, `0x4C99A9`) once and the hibernation grid
    /// (`FUN_004F8460`) once per call, from `FUN_004C09C0`'s one world update per tick whatever the
    /// state; a round of [`run_boot_flow`] is one such frame at the engine's 60 Hz fixed step.
    pub const FRAME_DT: f32 = 1.0 / 60.0;
    /// The script time with nothing to do after which [`run_boot_flow`]'s boot has settled, seconds.
    pub const IDLE_SECONDS: f32 = 2.0;
    /// The script time a round advances for a caller that spins several rounds a frame, seconds.
    pub const ROUND_DT: f32 = 0.1;
    /// The rounds in a row with nothing to do after which a [`Self::ROUND_DT`] round's boot has settled.
    const IDLE_ROUNDS: u32 = 20;

    /// Run the scripts' boot entry (see [`run_boot_flow`]); the rounds then carry it to its end.
    ///
    /// `character` is the hero the front end chose (or the save's): it becomes the profile's character
    /// byte (`+0x61`), which the join hands `OnPlayerJoined` as `iIndex` ([`player_joined`]).
    pub fn start(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>, character: &str, master: &str) -> BootFlow {
        host.borrow().player.borrow_mut().profile.character =
            hero_index(character).unwrap_or_else(|| boot_stop(format_args!("the boot hero {character:?} is none of mattias, chris, jen")));
        // The world loads after the front end: `Sys.FinishedShell` answers true (`[0x1175A72]` = 1 in
        // the new-game capture), so `GameBootstrap.Init` returns before the intro movies. The same step of the
        // load (`0x4BC744`) clears `[0xCFE3A9]`: a front end opened after this game plays no intros.
        host.borrow_mut().finished_shell = true;
        host.borrow_mut().shell_latches.play_intro_movies = false;
        start_boot_flow(sh, host, master);
        BootFlow { joined: false, idle_rounds: 0, idle_limit: Self::IDLE_ROUNDS, master: master.to_string(), level_requested: false }
    }

    /// `LevelBootstrap.LoadLevel(level, master)`, called by name the way the engine calls it
    /// (`0x5A0CC0` with module `0x49309051`; sites `0x4BCED6`, `0x6CF6FC`) once `gamebootstrap`'s pass
    /// is done: the call needs `levelbootstrap` past state 3 (`0x5A0C30`), and the new-game capture
    /// stamps `levelbootstrap` 28 and `gamebootstrap` 29, before every module of the master's pass.
    fn load_level(&mut self, sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>) {
        let level = host.borrow().get_level_name();
        let master = self.master.clone();
        let call = || -> mercs2_script::mercs2_luac::rt::Result<()> {
            let modules: mercs2_script::mercs2_luac::rt::Table = sh.lua().globals().get("_MODULES")?;
            let lb: mercs2_script::mercs2_luac::rt::Table = modules.raw_get("levelbootstrap")?;
            let f: mercs2_script::mercs2_luac::rt::Function = lb.get("LoadLevel")?;
            // `0x4BCED6` pushes (nil, nil, false) and `0x5A0CC0` appends the module env; the level and
            // master are passed by name here, which is what LoadLevel's nil defaults read
            // (`Sys.GetLevelName`, `Sys.GetMasterScriptName`).
            f.call::<()>((level.as_str(), master.as_str(), false, lb.clone()))
        };
        if let Err(e) = call() {
            lua_error(format_args!("LevelBootstrap.LoadLevel({level:?}, {master:?}): {e:?}"));
        }
        self.level_requested = true;
    }

    /// Counts a settled boot in script time: the idle rounds are those that make up `seconds` at `dt`
    /// a round.
    pub fn idle_after_seconds(&mut self, seconds: f32, dt: f32) {
        self.idle_limit = (seconds / dt).ceil() as u32;
    }

    /// One round: `service` the world, pump the scripts by `dt` seconds, join the player once its
    /// callback is bound, and service the requested game states. True once the boot has gone idle:
    /// [`Self::IDLE_ROUNDS`] rounds in a row with no state request, no script output and a settled
    /// world. A timer still to fire is not seen, so idle means settled only to a caller whose rounds
    /// advance the scripts far enough to pass every timer ([`run_boot_flow`]'s do).
    pub fn round(&mut self, sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>, dt: f32, service: &mut dyn FnMut() -> bool) -> bool {
        let before = host.borrow().lua_log_lines;
        let world_settled = service();
        pump_resident(sh, host, dt);
        let level_requested_now = !self.level_requested && sh.script_state("gamebootstrap") == 5;
        if level_requested_now {
            self.load_level(sh, host);
        }
        if !self.joined && host.borrow().player_joined_callback_bound() {
            player_joined(host);
            self.joined = true;
        }
        let serviced = service_game_states(sh, host);
        // Progress = a state was serviced OR the Lua produced new output (a timer/callback fired).
        // A queued `dynamic_import` is work still to do: retail's load waits for the table to empty
        // (`FUN_005A1D90`).
        // So is a script still queued, or a required asset not yet served.
        let progressed = serviced
            || level_requested_now
            || host.borrow().lua_log_lines != before
            || !world_settled
            || sh.dynamic_imports_pending() > 0
            || !sh.queued_scripts().is_empty()
            || !host.borrow().required_assets.is_empty();
        if progressed {
            self.idle_rounds = 0;
        } else {
            self.idle_rounds += 1;
        }
        // Truly settled: no state requests, no timers, no callbacks, no pending activation.
        self.idle_rounds >= self.idle_limit
    }

    /// Whether the player has joined (the join callback is queued; the next pump runs it).
    pub fn joined(&self) -> bool {
        self.joined
    }

    /// The end of the rounds: a boot that never joined the player is fatal.
    pub fn finish(self) {
        if !self.joined {
            boot_stop(format_args!(
                "the boot settled without registering the player-joined callback — `_AttemptGameplaySetup(\"static\")` \
                 (xQ!L.lua:719-720) never ran, so the static layers never all completed"
            ));
        }
        println!("[world] ===== boot flow settled =====");
    }
}

/// The game state's `Sys.RequiredAsset` processor (`0x4C29C0`; body read in the x360 twin
/// `0x82218B80`): one priority level at a time, highest first. A level is first requested, then served
/// on later runs: a layer of it is dropped once its load request has completed, a script is dropped and
/// queued (`0x59CD30`) since every script of the mounted archives is resident; when the level is
/// empty the next lower one is requested. `levelbootstrap` asks for `<level>_base` at −2 and the master
/// at −3 (`levelbootstrap.lua:15-16`), so the master is queued once the base layer is in. Another asset
/// type is an error: no shipped script asks for one.
pub fn service_required_assets(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>) {
    let mut h = host.borrow_mut();
    let Some(level) = h.required_assets.iter().map(|r| r.2).max() else { return };
    if h.required_level != Some(level) {
        h.required_level = Some(level);
        // The request (`0x873F20(key, 3)`): find or create, AddRef — the master's reference.
        let scripts: Vec<String> = h.required_assets.iter().filter(|r| r.2 == level && r.1 == "script").map(|r| r.0.clone()).collect();
        drop(h);
        for name in scripts {
            if let Err(e) = sh.add_script_ref(&name) {
                lua_error(format_args!("Sys.RequiredAsset({name:?}, \"script\"): {e:?}"));
            }
        }
        return;
    }
    let pending = std::mem::take(&mut h.required_assets);
    let mut queue = Vec::new();
    for (name, kind, priority) in pending {
        if priority != level {
            h.required_assets.push((name, kind, priority));
            continue;
        }
        match kind.as_str() {
            "layer" if h.layer_request_status("Load", &name).is_none() => h.required_assets.push((name, kind, priority)),
            "layer" => {}
            "script" => queue.push(name),
            other => lua_error(format_args!("Sys.RequiredAsset({name:?}, {other:?}, {priority}): no shipped script asks for a {other:?}")),
        }
    }
    drop(h);
    for name in queue {
        if let Err(e) = sh.queue_script(&name) {
            lua_error(format_args!("Sys.RequiredAsset({name:?}, \"script\"): {e:?}"));
        }
    }
}

impl GameScriptHost {
    /// The post `0x6BC52F`: a full ring (8 entries) drops the message, as the exe's `jge 0x6BC5B7` does.
    fn post_alarm(&mut self, guid: u64, word: u32) {
        if self.alarm_ring.len() < 8 {
            self.alarm_ring.push((guid, word));
        }
    }

    /// The alarm queue's reader: each entry's word picks the alarm's state (0 on, 1 off, 2 flip the component's first
    /// byte, INFERRED from the original's `Alarm.OnUse` lines in `ws-alarm3a/log.txt`; the exe's reader after pop
    /// `0x2475430` is a SecuROM slot not read) and the alarm's script gets `OnUse(guid, state)`. Returns the
    /// `(guid, script, state)` calls to make.
    pub fn take_alarm_uses(&mut self) -> Vec<(u64, Option<u32>, bool)> {
        let ring = std::mem::take(&mut self.alarm_ring);
        ring.into_iter()
            .map(|(guid, word)| {
                let on = match word {
                    0 => true,
                    1 => false,
                    _ => !self.alarms.contains(&guid),
                };
                if on {
                    self.alarms.insert(guid);
                } else {
                    self.alarms.remove(&guid);
                }
                (guid, self.object_script_of.get(&guid).copied(), on)
            })
            .collect()
    }
}

/// What one drain of the ObjectScript calls did, for the callers' tests and the run's report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectScriptRun {
    /// `(script name, callback)` of each call that ran, in order.
    pub ran: Vec<(String, &'static str)>,
    /// Each call whose Lua errored: `(script name, callback, message)`. The exe pops and drops the message
    /// (`0x675E08..0x675E2C`); the port logs it once per script and message.
    pub errors: Vec<(String, &'static str, String)>,
}

thread_local! {
    static OBJECT_SCRIPT_ERRORS_LOGGED: RefCell<std::collections::BTreeSet<(String, String)>> = const { RefCell::new(std::collections::BTreeSet::new()) };
}

/// The ObjectScript calls the streaming world queued ([`crate::game_world::StreamingWorld::take_object_script_ops`]),
/// run in order with no borrow held across a call: `OnActivate(guid, RuntimeOwnerGuid or nil, (float)Param, env)`
/// (`0x66C2D0` → `0x5A0F10` → `0x5A0CC0`), `OnDeactivate` the same and then the script's release (`0x66C350`,
/// `0x665F10`). A call into a script the loader has not readied, or an undefined function, does nothing; a Lua error is
/// dropped as the exe drops it, and logged once per script and message.
pub fn drain_object_scripts(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>, stream: &RefCell<crate::game_world::StreamingWorld>, world: &RefCell<World>) -> ObjectScriptRun {
    use crate::game_world::ObjectScriptOp;
    use mercs2_script::mercs2_luac::rt::{IntoLua, Value};
    let mut run = ObjectScriptRun::default();
    let ops = stream.borrow_mut().take_object_script_ops();
    for op in ops {
        let mut change = None;
        let (guid, record, name, release) = match op {
            ObjectScriptOp::Activate { guid, record } => (guid, record, "OnActivate", false),
            ObjectScriptOp::Deactivate { guid, record } => (guid, record, "OnDeactivate", true),
            ObjectScriptOp::Death { guid, record } => (guid, record, "OnDeath", false),
            ObjectScriptOp::StateChange { guid, node, state, record } => {
                change = Some((node, state));
                (guid, record, "OnStateChange", false)
            }
        };
        if name == "OnActivate" {
            host.borrow_mut().object_script_of.insert(u64::from(guid), record.script);
        }
        let guids = host.borrow().guids();
        let entity = guids.borrow().entity_of(guid);
        let owner: Option<u32> = match entity {
            Some(e) => {
                let w = world.borrow();
                let row = w.get::<&mercs2_combat::components::RuntimeOwnerGuid>(e).map(|o| o.0).ok();
                row
            }
            None => None,
        };
        let script = sh.script_name(record.script).unwrap_or_else(|| format!("0x{:08X}", record.script));
        let args = (|| -> Result<Vec<Value>, mercs2_script::mercs2_luac::rt::Error> {
            let mut v = vec![mercs2_script::Guid(u64::from(guid)).into_lua(sh.lua())?];
            // The machine's call pushes the guid, the node and the state, each as the same kind of value (`0x4D4153..0x4D41A1`).
            if let Some((node, state)) = change {
                v.push(mercs2_script::Guid(u64::from(node)).into_lua(sh.lua())?);
                v.push(mercs2_script::Guid(u64::from(state)).into_lua(sh.lua())?);
                return Ok(v);
            }
            // The kill handler's call passes `(guid, (float)Param)` (`0x5246B1..0x5246CC`); the listener's two pass the owner between.
            if name != "OnDeath" {
                v.push(mercs2_script::Guid(u64::from(owner.unwrap_or(0))).into_lua(sh.lua())?);
            }
            v.push(Value::Number(record.param as f32));
            Ok(v)
        })();
        let result = args.and_then(|a| sh.call_object_script(record.script, name, a));
        match result {
            Ok(true) => {
                println!("[objscript] {script}.{name}(0x{guid:08X}, owner {owner:?}, {})", record.param);
                run.ran.push((script.clone(), name));
            }
            Ok(false) => {}
            Err(e) => {
                let msg = format!("{e}");
                run.errors.push((script.clone(), name, msg.clone()));
                if OBJECT_SCRIPT_ERRORS_LOGGED.with(|s| s.borrow_mut().insert((script.clone(), msg.clone()))) {
                    println!("[objscript] {script}.{name}(0x{guid:08X}) raised: {msg}");
                }
            }
        }
        if release {
            if let Err(e) = sh.release_object_script(record.script) {
                println!("[objscript] release of {script} for 0x{guid:08X}: {e:?}");
            }
        }
    }
    run
}

/// The alarm queue's entries as `OnUse(guid, state)` calls into each alarm's own script; run inside the script pump
/// (with the ground lent), where the script's `Pg.FastCollectBuildings` can read the physics owners.
pub fn drain_alarm_queue(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>) {
    use mercs2_script::mercs2_luac::rt::{IntoLua, Value};
    let uses = host.borrow_mut().take_alarm_uses();
    for (guid, script, on) in uses {
        let Some(script) = script else {
            println!("[unported] 0x02475430 alarm queue entry for 0x{guid:08X}: no ObjectScript activated for it (the reader at 0x2475430 is not ported past the pop)");
            continue;
        };
        let args = mercs2_script::Guid(guid).into_lua(sh.lua()).map(|g| vec![g, Value::Boolean(on)]);
        // The exe drops a script error (`0x675E08..0x675E2C`); a Lua error is logged.
        if let Err(e) = args.and_then(|a| sh.call_object_script(script, "OnUse", a)) {
            lua_error(format_args!("Alarm OnUse(0x{guid:08X}, {on}): {e:?}"));
        }
    }
}

/// Fire the `Event.GameStateChange` events for each `Sys.RequestGameState` the scripts made since the
/// last call: each requested state completes at once, enter then exit. True when there was one.
///
/// Firing the "exit" phase runs the state's ReadyToExit callbacks — for WaitForStreaming that is
/// `_SecondaryStreamComplete → _StartPlayerVisibleGameplay → WifMissionFlow.Refresh(Exit,
/// WAITFORGAME)`, the chain that reaches GlobalExit. An error is logged and the next state goes on ([`lua_error`]).
pub fn service_game_states(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>) -> bool {
    let states = host.borrow_mut().take_pending_game_states();
    let serviced = !states.is_empty();
    for st in states {
        // The atmosphere's load reset (x360 `FUN_8220E950`, PC `0x4B99A0` of the game-state table at
        // `0xBAD0E8`..) runs in the load, after the boot's `SetDefaultAtmosphere`. Which state's
        // enter runs it is INFERRED: `WaitForStreaming`, the one a level's load goes through, with
        // the immediate mode on as the retail rows have it.
        if st.eq_ignore_ascii_case("WaitForStreaming") {
            host.borrow().atmosphere_regions().borrow_mut().world_loaded();
            // The wait's update asks for `ingame` when it ends (`0x4BA200`); the boot completes the wait at once,
            // so the play pump enters `ingame` first ([`service_play_states`]).
            host.borrow_mut().streaming_wait_done = true;
            // `0x4B9AD7`: the enter ends with the road graph's build.
            crate::gps::build_graph(host);
        }
        // `{e:?}` deliberately, not `{e}`: a runtime error's Display carries the Lua traceback,
        // but a binding ARGUMENT-conversion failure (`Error::BadArgument`) prints only its cause
        // — "bad argument #1: error converting Lua nil to f64" with no hint which binding, which
        // is unactionable. The Debug form keeps the wrapper, naming the function.
        if let Err(e) = sh.fire_state_change(&st, "enter") {
            lua_error(format_args!("GameStateChange({st}, enter): {e:?}"));
        }
        if let Err(e) = sh.fire_state_change(&st, "exit") {
            lua_error(format_args!("GameStateChange({st}, exit): {e:?}"));
        }
    }
    serviced
}

/// The engine's game-state machine in play, one tick of it (the pump `0x004C09C0`): each state the
/// scripts asked for since the last tick becomes the current one, the one before it broadcasting its
/// `exit` and the new one its `enter`; then the current state updates. `waitforstreaming`'s update
/// (`0x004BA200`) asks for `ingame` once it has been current for more than 20 ticks with the world
/// settled around the player (`world_settled`, [`crate::game_world::StreamingWorld::settled`]), or for
/// more than 120 s whatever the world does; so the `exit` a teleport's scripts wait on comes when
/// what they moved the player into has streamed in. The other states' updates ask for nothing here
/// (`loading`'s own move to `waitforplayer` is not played: no script asks for `loading` in play).
///
/// Before the first request there is no current state, and nothing exits.
pub fn service_play_states(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>, world_settled: bool, dt: f32) {
    /// `0x004BA270`: more frames than this in the state before the streaming test counts.
    const WAIT_FRAMES: u32 = 20;
    /// `[0x00D28B90]`: the state gives up waiting after this long.
    const WAIT_SECONDS: f32 = 120.0;
    let fire = |state: &str, phase: &str| {
        if let Err(e) = sh.fire_state_change(state, phase) {
            lua_error(format_args!("GameStateChange({state}, {phase}): {e:?}"));
        }
    };
    // The broadcast `0x4C9E70` carries the state's hash and the phase's; the GUI's parse of it (`0x5F0750`)
    // names seven states and pushes the phase as `Enter` / `Exit` (`0xBBA710`, `0xBBA6F8`).
    let gui = |state: &str, phase: &str| {
        let mut args = Vec::new();
        match gui_state_name(state) {
            Some(name) => args.push(mercs2_script::GuiArg::Str(name.to_string())),
            None => lua_error(format_args!("GuiGameStateChange: the GUI names no state {state} (0x5F0750 -> 0x4B2A50); its handlers get the phase alone")),
        }
        args.push(mercs2_script::GuiArg::Str(phase.to_string()));
        if let Err(e) = sh.fire_gui_event(mercs2_script::GuiEvent::GameStateChange, None, &args) {
            lua_error(format_args!("GuiGameStateChange({state}, {phase}): {e:?}"));
        }
    };
    {
        let mut h = host.borrow_mut();
        // `0x4C09CC..0x4C09E9`: with `[0x1175F2F]` set the keyboard writes the menu actions (`+0x18 = 2`); the
        // `+0x88 = 1` beside it is not held by the port's input record.
        if h.shell_state {
            h.menu_key_frames = 2;
        }
        // RunFrame's start (`0x630F02..0x630F26`): the unloading's device-reset request 1 is answered 2.
        if h.device_reset == 1 {
            println!("[unported] 0x00630F0B the device reset the unloading asks for (0x74CC80, [0xDFC2F8] vtable +4/+0xC/+8) (owner: render)");
            h.device_reset = 2;
        }
        if h.play_state.is_none() && std::mem::take(&mut h.streaming_wait_done) {
            h.pending_game_states.insert(0, "ingame".to_string());
        }
    }
    let states = host.borrow_mut().take_pending_game_states();
    for st in states {
        let before = host.borrow_mut().play_state.replace((st.clone(), 0, 0.0));
        // `0x4C0FA0`: the state's exit (`vt+8`), then the broadcast; `0x4C0F10`: `vt+0xC`, the enter (`vt+4`), then
        // the broadcast.
        if let Some((old, _, _)) = before {
            state_exit(host, &old);
            fire(&old, "exit");
            gui(&old, "Exit");
        }
        state_enter(host, &st);
        fire(&st, "enter");
        gui(&st, "Enter");
    }
    let current = host.borrow().play_state.as_ref().map(|(s, _, _)| pandemic_hash_m2(s));
    match current {
        Some(STATE_PAUSE) => pause_update(host),
        Some(STATE_PDA) => pda_update(host),
        Some(STATE_INGAME) => ingame_update(host),
        Some(STATE_UNLOADING) => unloading_update(host, dt),
        _ => {}
    }
    let mut h = host.borrow_mut();
    let done = match h.play_state.as_mut() {
        Some((state, frames, seconds)) if state.eq_ignore_ascii_case("waitforstreaming") => {
            *frames += 1;
            *seconds += dt;
            (*frames > WAIT_FRAMES && world_settled) || *seconds > WAIT_SECONDS
        }
        _ => false,
    };
    if done {
        h.pending_game_states.push("ingame".to_string());
    }
}

/// `pandemic_hash_m2("ingame")`, the state table's slot 14 (vtable `0xBB0368`).
const STATE_INGAME: u32 = 0x57B5_E35A;
/// `pandemic_hash_m2("pause")`, slot 0 (vtable `0xBB00D4`).
const STATE_PAUSE: u32 = 0xC819_2FE5;
/// `pandemic_hash_m2("pda")`, slot 19 (vtable `0xBB03A0`).
const STATE_PDA: u32 = 0xFA62_754E;
/// `pandemic_hash_m2("shell")` (vtable `0xBB00B8`) and `pandemic_hash_m2("lobby")` (vtable `0xBB0208`).
const STATE_SHELL: u32 = 0x51BF_F7B1;
const STATE_LOBBY: u32 = 0x9AC5_91FB;
/// `pandemic_hash_m2("unloading")` (vtable `0xBB01B4`) and `pandemic_hash_m2("unloadshell")` (vtable `0xBB01D0`).
const STATE_UNLOADING: u32 = 0x7D0B_162C;
const STATE_UNLOADSHELL: u32 = 0x20BC_86EA;
/// `cmp [list+8], 0x40; jg`: the GUI's queue takes an event while it holds no more than this many.
const GUI_QUEUE_CAP: usize = 0x40;
/// The pad's start button, `BUTTON_SYS1`.
const BUTTON_START: u32 = 23;

/// The names `0x5F0750` gives a state's hash for the GUI's `GuiGameStateChange`; every other state is the binder's
/// error (`0x4B2A50`) and pushes no name.
pub(crate) fn gui_state_name(state: &str) -> Option<&'static str> {
    match pandemic_hash_m2(state) {
        0xC549_813F => Some("SupportMenu"),
        0x3463_CBBF => Some("SeatMenu"),
        0x51BF_F7B1 => Some("Shell"),
        0x96FB_0F27 => Some("Loading"),
        STATE_PAUSE => Some("Pause"),
        0xED87_E746 => Some("Precache"),
        0xEE09_15FC => Some("Attract"),
        _ => None,
    }
}

/// `sscanf(s, "%d,%d")`: each `%d` skips white space and reads a sign and digits (an overflow wraps: INFERRED, the
/// movie sends map pixels × 4); the `,` must follow the first at once. `None` for a value not read.
fn scan_two_ints(s: &str) -> (Option<i32>, Option<i32>) {
    fn int(s: &str) -> Option<(i32, &str)> {
        let s = s.trim_start();
        let (neg, rest) = match s.as_bytes().first() {
            Some(b'-') => (true, &s[1..]),
            Some(b'+') => (false, &s[1..]),
            _ => (false, s),
        };
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let n = rest[..digits].bytes().fold(0i32, |n, d| n.wrapping_mul(10).wrapping_add(i32::from(d - b'0')));
        Some((if neg { n.wrapping_neg() } else { n }, &rest[digits..]))
    }
    let Some((x, rest)) = int(s) else { return (None, None) };
    let z = rest.strip_prefix(',').and_then(int).map(|(z, _)| z);
    (Some(x), z)
}

/// One question of the profile manager's message box (`0x615680`'s arguments): string-table keys, 0 for none.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Ask {
    title: u32,
    text: u32,
    buttons: i32,
    yes: u32,
    no: u32,
    cancel: bool,
    /// `[0x1175FD8]`: a box up with a higher one stays.
    priority: i32,
    last: bool,
}

/// The unloading state's own fields: its step `+8` (1 at the enter, 17 once it has asked for the shell), the
/// seconds `+0xC` and the frames `+0x10` the update counts (`0x4BB24C..0x4BB25E`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Unloading {
    step: u32,
    seconds: f32,
    frames: u32,
}

/// The unloading state's update `0x4BB230`: its steps (the jump table `0x4BBED4`) take the play session down and
/// end by asking for `shell`, or `unloadshell` while a mission to skip to is set (`[0x1175B38]`, `0x4BBE62`).
fn unloading_update(host: &Rc<RefCell<GameScriptHost>>, dt: f32) {
    let mut h = host.borrow_mut();
    h.unloading.seconds += dt;
    h.unloading.frames += 1;
    let client = h.net.borrow().mode == NetMode::Client;
    let u = h.unloading;
    match u.step {
        1 => {
            if client {
                println!("[unported] 0x004BB29D unloading step 1: a client's leave message 0x4BDDA0 (owner: network)");
            }
            h.unloading.step = 2;
        }
        2 => {
            if client {
                println!("[unported] 0x004BB2C6 unloading step 2: a client waits on 0x6CDAA0 (owner: network)");
            }
            h.unloading.step = 3;
        }
        3 => {
            // `0x4BB2EC`: on with the loading screen up (`[0x1175FB0]+0x30`), or after 2 s (`[0xB92874]`), when the
            // screen is forced (`0x60B2F0`). The port's loading screen is up from the enter.
            println!("[unported] 0x004BB323 unloading step 3: the GUI's viewport flags, [0x117634C]+4, the movie 0x608590, 0x4BC530, 0x4BBFC0, the posts 0x4BDF80 (owners: gui, movies, unassigned)");
            h.reset_singleton_done = false;
            h.device_reset = 0;
            if h.skip_mission().is_empty() {
                println!("[unported] 0x004BB3B6 unloading step 3: the session events 5 and 4 through 0x4BDE40 (owner: network)");
            }
            h.save.unloading = true;
            h.unloading.step = 4;
        }
        4 => {
            // `0x4BB42E`: waits for the scripts' `Pg.ResetSingletonDone`.
            if !h.reset_singleton_done {
                return;
            }
            println!("[unported] 0x004BB45A unloading step 4: the client's save flags of [0x1176054], the master script's release 0x872F80 (owners: profile and saves, scripts)");
            h.unloading.step = 5;
        }
        5 => {
            // `0x4BB4A2`: waits for `[0x11759AC]` (no writer in the unpacked image) and an idle stream manager.
            println!("[unported] 0x004BB4A2 unloading step 5: the wait on [0x11759AC] and the stream manager's queues, then 0x531360, 0x4A3FB0 (owners: streaming, unassigned)");
            h.unloading.step = 6;
        }
        6..=10 => {
            const STEPS: [u32; 5] = [0x4BB4E9, 0x4BB59B, 0x4BB625, 0x4BB6CB, 0x4BB934];
            println!("[unported] 0x{:08X} unloading step {}: the play session's objects go with the session (the leave drops the world)", STEPS[(u.step - 6) as usize], u.step);
            h.unloading.step += 1;
        }
        11 => {
            // `0x4BBC47`: waits for the delete queue `0x4F2C30` to empty.
            h.unloading.step = 12;
        }
        12 => {
            println!("[unported] 0x004BBC6D unloading step 12: the movie wait 0x601CB0 and the GUI's [0x1175FB0]+4, [0xE7ADFC]+0x108 (owners: movies, gui)");
            h.unloading.seconds = 0.0;
            h.unloading.frames = 0;
            h.unloading.step = 13;
        }
        13 => {
            // `0x4BBCC7`: after 6 frames.
            if u.frames <= 6 {
                return;
            }
            println!("[unported] 0x004BBCD1 unloading step 13: 0x4C4920, 0x481BF0, 0x631D00, 0x43E110, 0x60AE10, 0x60E450, 0x619B50, 0x615970, 0x4C17B0 (owners: unassigned)");
            h.unloading.step = 14;
            h.device_reset = 1;
        }
        14 => {
            // `0x4BBDA0`: RunFrame's device reset answers 2.
            if h.device_reset != 2 {
                return;
            }
            h.device_reset = 0;
            h.unloading.seconds = 0.0;
            h.unloading.frames = 0;
            h.unloading.step = 15;
        }
        15 => {
            // `0x4BBDE1`: after 1 frame or 0.5 s (`[0xBBB99C]`).
            if u.frames <= 1 && u.seconds <= 0.5 {
                return;
            }
            println!("[unported] 0x004BBDFC unloading step 15: 0x4B87A0(0, 0) (owner: unassigned)");
            h.unloading.step = 16;
        }
        16 => {
            // `0x4BBE1D`: the required assets (`0x4C29C0`) until none is pending (`[0x1175CDC]+0x54`).
            println!("[unported] 0x004BBE1D unloading step 16: the required-asset pass 0x4C29C0 and [0xDFC2F8]+0x2B94 (owners: streaming, render)");
            h.unloading.step = 17;
            let next = if h.skip_mission().is_empty() { "shell" } else { "unloadshell" };
            h.pending_game_states.push(next.to_string());
        }
        _ => {}
    }
}

/// `[0x1175FBE]` open, `[0x1175FC0..0x1175FD8]` the question and the hash of its name, `[0x1175FE4]` which
/// command asked it. `Default` is the reset `0x615970`, which zeroes all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct MessageBox {
    open: bool,
    ask: Ask,
    name: u32,
    id: u32,
}

/// One event the engine queues for the GUI: its `EventType`, the player it is for (`record+4`, which the scripts read
/// as `uPlayerGuid`; none for every player) and its number fields in the order they were added (`0x60D4C0`, type 1
/// at `+0x94`).
#[derive(Clone, Debug, PartialEq)]
pub struct GuiPost {
    pub event_type: &'static str,
    pub player: Option<u64>,
    pub fields: Vec<(String, f64)>,
    /// The string fields, set after the number fields (`TextBufferAddMessage`'s `sMessage`).
    pub texts: Vec<(String, String)>,
}

impl GuiPost {
    /// The `ControllerInput` event `0x6AB290` and `0x4B9510` build: `ButtonPress`, `ButtonPress1`, … for each
    /// button newly down, `ButtonReleased`, `ButtonReleased1`, … for each released (the `%d` names count from the
    /// second, `0xBAD3C0`, `0xBAD3DC`), then the analog fields; `None` when nothing went in.
    pub fn controller_input(player: Option<u64>, pressed: &[u32], released: &[u32], analog: &[(&str, f32)]) -> Option<GuiPost> {
        let mut fields = Vec::new();
        for (base, buttons) in [("ButtonPress", pressed), ("ButtonReleased", released)] {
            for (n, &b) in buttons.iter().enumerate() {
                let name = if n == 0 { base.to_string() } else { format!("{base}{n}") };
                fields.push((name, f64::from(b)));
            }
        }
        fields.extend(analog.iter().map(|(name, v)| (name.to_string(), f64::from(*v))));
        (!fields.is_empty()).then_some(GuiPost { event_type: "ControllerInput", player, fields, texts: Vec::new() })
    }
}

/// The enter of a state (`vt+4`): the pause's `0x4B9260` and the pda's `0x4BD7D0` stop the game's time
/// (`[0x1175A8D] = 1`).
fn state_enter(host: &Rc<RefCell<GameScriptHost>>, state: &str) {
    let mut h = host.borrow_mut();
    match pandemic_hash_m2(state) {
        STATE_PAUSE => {
            // `0x4B92C3..0x4B9393`: two look posts of 0 for the local character, yaw then pitch, so the camera does
            // not keep turning under the menu.
            let character = h.local_character().and_then(|c| u32::try_from(c).ok()).unwrap_or(0);
            for id in [crate::vehicle::controls::look::YAW, crate::vehicle::controls::look::PITCH] {
                h.post_camera(crate::camera_shake::CameraPost {
                    record: crate::vehicle::controls::CameraRecord { h0: character, h1: 0, id, value: 0.0 },
                    f2: 0.0,
                    pos: [0.0; 3],
                    key: 0,
                });
            }
            h.menu_pad_reset = true;
            h.paused = true;
            println!(
                "[unported] 0x004B92BB pause enter: the command post 0x4BDEE0 to the local character, the pads' rumble records 0x14537F8 and [[0x1175F7C]+0x32] (owners: player, input)"
            );
        }
        // The lobby's enter `0x4BD060`: the shell finder's answer becomes the profile manager's widget
        // (`0x4BD0AC..0x4BD0E1`); in play no Shell widget is up, so the answer is none.
        STATE_LOBBY => {
            h.profile_finder(None);
            println!("[unported] 0x004BD069 lobby enter: the four records at [0xED1D08] and [0xED1D0C] (owner: network)");
        }
        STATE_PDA => {
            h.pda_state_left = false;
            h.paused = true;
            println!("[unported] 0x004BD7EC pda enter: [[0x1175F7C]+0x32] = 1 (owner: input)");
        }
        // The unloading's enter `0x4BB030`: the loading screen shows (`0x60AFA0`), the step is 1, the time stops.
        STATE_UNLOADING => {
            h.loading_screen = Some(true);
            h.unloading = Unloading { step: 1, seconds: 0.0, frames: 0 };
            h.paused = true;
            // 0x4BB045: the push's startShell latch [0x1175FBC], so the next front end's push sends it again
            h.shell_latches.start_shell_sent = false;
            println!("[unported] 0x004BB045 unloading enter: [0x1175A78] = 0, the records of [0xED1D08] and [0xED1D0C] = 1 (owners: profile and saves, network)");
        }
        // The shell's enter in play is the session's end: the front end takes over (`0x4BBEA5` asked for it).
        STATE_SHELL => {
            h.front_end_requested = true;
        }
        _ => {}
    }
}

/// The exit of a state (`vt+8`): the pause's `0x4B9430` and the pda's `0x4BD7F0` let the time run again.
fn state_exit(host: &Rc<RefCell<GameScriptHost>>, state: &str) {
    let mut h = host.borrow_mut();
    match pandemic_hash_m2(state) {
        STATE_PAUSE => {
            // `0x4B9445..0x4B9503`: a menu's widget the profile manager holds is told `requestClose(true)`; the
            // manager lets go of it and its message box.
            if let (Some(widget), false) = (h.profile_widget, h.profile_widget_found) {
                if h.widgets_ref().get(widget).is_some_and(|w| w.flash.is_some()) {
                    h.hud.request_flash(widget, mercs2_ui::FlashRequest::Invoke { name: "requestClose".into(), args: vec![mercs2_ui::FlashArg::Bool(true)] });
                }
            }
            h.paused = false;
            println!("[unported] 0x004B94A6 pause exit: the profile manager's save close 0x634070 (owner: profile and saves), the pads' restore 0x4FB600 (owner: input)");
            h.profile_widget = None;
            h.profile_widget_found = false;
            h.message_box = MessageBox::default();
        }
        STATE_PDA => {
            h.paused = false;
            h.pda_state_left = true;
        }
        // The unloading's exit `0x4BB0A0`: the time runs, the loading screen closes (`0x60B290`).
        STATE_UNLOADING => {
            h.paused = false;
            h.loading_screen = Some(false);
            println!("[unported] 0x004BB0A3 unloading exit: [0xED1D08] records, [0x1175FB0]+0xD/+0x10, the viewports' flags, [0x1175CDC]+0x62, the level and master names from [0x1175AF8] / [0x1175BB8] (owners: network, gui)");
        }
        // The shell's exit `0x4B8CD0` (vtable `0xBB00B8`), the lobby's `0x4BD100` (`0xBB0208`) and the exit
        // `0x4BDC20` of state `0xED87E746` (`0xBB03F4`) end alike: a finder's widget, or none, is dropped.
        STATE_SHELL | STATE_LOBBY | 0xED87_E746 => {
            if h.profile_widget.is_none() || h.profile_widget_found {
                h.profile_widget = None;
                h.profile_widget_found = true;
            }
            if pandemic_hash_m2(state) == STATE_SHELL {
                h.shell_state = false;
                h.paused = false;
                println!("[unported] 0x004B8D02 shell exit: the pads' restore 0x4FB600, the profile manager's save close 0x634070 (owners: input, profile and saves)");
            }
        }
        _ => {}
    }
}

/// The ingame state's update (`0x4BD500`) and the pump's start check after it (`0x4C0B4D` → `0x4C0C70`, its body
/// `0x2485CA0`): with a PDA widget set the keyboard reads the menu actions; a start press of a player who may press
/// it (`0x4BEAB0` with code 23) asks for `pause`.
fn ingame_update(host: &Rc<RefCell<GameScriptHost>>) {
    let mut h = host.borrow_mut();
    if h.pda_player.is_some() {
        h.menu_key_frames = 2;
    }
    if mercs2_script::pad_pressed_slot(&*h, BUTTON_START as u8, 1).is_some() {
        h.pending_game_states.push("pause".to_string());
    }
}

/// The pause state's update (`0x4B9510`): a start press on the pause's pad asks for `ingame`
/// (`0x4B9535..0x4B956D`, not while `[0x1175FBE]`, the profile manager's save is open); otherwise, with the GUI up,
/// the buttons 1..31 newly down and released on that pad go to the GUI as one `ControllerInput` event for no
/// player. The keyboard reads the menu actions.
fn pause_update(host: &Rc<RefCell<GameScriptHost>>) {
    let mut h = host.borrow_mut();
    h.menu_key_frames = 2;
    let (pressed, _, released) = h.pad_bits;
    if pressed & 1 << BUTTON_START != 0 && !h.message_box.open {
        h.pending_game_states.push("ingame".to_string());
        return;
    }
    let bits = |word: u64| (1..32u32).filter(|b| word & 1 << b != 0).collect::<Vec<_>>();
    if let Some(post) = GuiPost::controller_input(None, &bits(pressed), &bits(released), &[]) {
        h.post_gui(post);
    }
}

/// The pda state's update (`0x4BD810`): once its exit has run it asks for `ingame`; the keyboard reads the menu
/// actions.
fn pda_update(host: &Rc<RefCell<GameScriptHost>>) {
    let mut h = host.borrow_mut();
    if h.pda_state_left {
        h.pending_game_states.push("ingame".to_string());
    }
    h.menu_key_frames = 2;
}

/// The GUI's frame: the events the engine queued since the last one (`[0x1175FB0]+0x5C`) join the list the
/// scripts' own `SentEvent`s are on (`MrxGuiBase.GetEventListTable`), then `MrxGuiBase.Run` works through it. The
/// engine holds references to both (with `ProcessEventImmediate`), taken by name at `0x24831B0`.
pub fn run_gui(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>) {
    use mercs2_script::mercs2_luac::rt;
    let posts = std::mem::take(&mut host.borrow_mut().gui_posts);
    let run = || -> rt::Result<bool> {
        let lua = sh.lua();
        let Ok(modules) = lua.globals().get::<rt::Table>("_MODULES") else { return Ok(false) };
        let Ok(base) = modules.get::<rt::Table>("mrxguibase") else { return Ok(false) };
        let list: rt::Table = base.get::<rt::Function>("GetEventListTable")?.call(())?;
        for post in &posts {
            let event = lua.create_table()?;
            event.set("EventType", post.event_type)?;
            if let Some(player) = post.player {
                event.set("uPlayerGuid", rt::Value::LightUserData(rt::LightUserData(player as usize as *mut std::ffi::c_void)))?;
            }
            for (name, value) in &post.fields {
                event.set(name.as_str(), *value)?;
            }
            for (name, value) in &post.texts {
                event.set(name.as_str(), value.as_str())?;
            }
            list.set(list.len() + 1, event)?;
        }
        base.get::<rt::Function>("Run")?.call::<()>(())?;
        Ok(true)
    };
    match run() {
        Ok(true) => {}
        Ok(false) if posts.is_empty() => {}
        Ok(false) => println!("[gui] MrxGuiBase is not loaded: {} queued GUI event(s) dropped", posts.len()),
        Err(e) => lua_error(format_args!("MrxGuiBase.Run: {e:?}")),
    }
}

fn start_boot_flow(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>, master: &str) {
    println!("[world] ===== vanilla boot Lua flow: MrxBootstrap.Start() =====");
    let resuming = host.borrow().boot_save_state().is_some();
    // `[0x1175B78]`, the name `Pg.LoadGame` / `Pg.SaveGame` call the master's `LoadSingleton` / `SaveSingleton` by.
    EngineHost::sys_set_master_script_name(&mut *host.borrow_mut(), master);
    println!(
        "[world] boot branch: {}",
        if resuming {
            let mid_contract = host.borrow().boot_save_state().map(|s| !s.retry_locations.is_empty()).unwrap_or(false);
            if mid_contract {
                "RESUME mid-contract -> checkpoint marker (in world, pre-PMC)"
            } else {
                "RESUME at hub -> Pmc_Entry1 (HQ entrance)"
            }
        } else {
            "NEW GAME -> VzaCon001_Start1 (opening contract)"
        }
    );
    // Drive the flow the way the engine does: it queues `gamebootstrap` (the shell-to-game stepper
    // requests `0x40CC2CB3` as a script, `0x4BC94D`); once its pass is done it calls
    // `LevelBootstrap.LoadLevel` ([`BootFlow::load_level`]), whose `Sys.RequiredAsset` requests queue
    // the master once the base layer is in ([`service_required_assets`]). The master's DEPS closure
    // (MrxBootstrap, MrxPlayer, MrxPmc, …) runs in its pass, and its Init is the real boot:
    // MrxBootstrap.Start() registers the callbacks, the master decides the spawn markers, and the
    // player-joined path spawns the hero (CreatePlayerCharacter → Pg.GetGuidByName →
    // Object.GetPosition → Pg.Spawn). The master's Init calls `Pg.LoadGame("InitialSaveData")`, which hands
    // `LoadSingleton` the profile's save from inside the call (`0x5A47E0`), while Init holds `_bNewSession`.
    // The stepper's request holds `gamebootstrap`'s one reference (the new-game capture: `+0x12` = 1,
    // and no script's DEPS names it).
    if let Err(e) = sh.add_script_ref("gamebootstrap").and_then(|()| sh.queue_script("gamebootstrap")) {
        boot_stop(format_args!("queue gamebootstrap: {e:?}"));
    }
    println!("[world] ===== boot flow started: gamebootstrap queued; servicing layers + state machine =====");
}

/// The engine's player-joined signal for the local player.
///
/// Retail wires it as `Player.SetPlayerJoinedCallback(MrxPlayer.OnPlayerJoined)` (`mrxplayer.lua:132`,
/// from `MrxPlayer.Start`), and the level script registers it only once the static layers are loaded:
/// `Init` runs `MrxBootstrap.Start` (which registers it) and then `MrxPlayer.Reset` (which removes it),
/// and `_AttemptGameplaySetup("static")` calls `MrxPlayer.Start` again (`xQ!L.lua:470-478, 714-720`).
/// So the spawn markers — which live in static layers — are named by the time the player joins.
///
/// The engine calls the stored callback with `(iPlayerId, sPlayerName, tCharacterConfig, bLocalPlayer,
/// iLocalId)` from a join record (`0x006CD410`, the join listener at vtable `0x00BD0138` `+0x38`;
/// x360 `FUN_82467230`): `pushnumber(+0x40)`, `pushstring(+0x00)`, a new table `{iIndex = +0x44,
/// iUpgrade = +0x45, iCostume = +0x46}`, `pushboolean(+0x47)`, `pushnumber(0)`, then a 5-argument call
/// (`0x005A06B0`). The record is built at `0x006D7890`: its name is the constant `"player"`
/// (`0x00BAD434`), and its three bytes are the profile's `+0x61`/`+0x62`/`+0x63`
/// (`[0x01176054]+0x10` then `+0x51..+0x53`, `0x006D78B2..0x006D78F3`). The five retail captures hold
/// that record at `0x014CA1E8`, and each one's `+0x44..+0x46` equals its profile's `+0x61..+0x63`.
///
/// The callback is queued on the player's join sink 0 and runs at the next pump's callback dispatch.
fn player_joined(host: &Rc<RefCell<GameScriptHost>>) {
    use mercs2_player::callbacks::{CallbackArg, CallbackSlot};
    let h = host.borrow();
    let mut players = h.player.borrow_mut();
    let p = players.profile;
    let config = vec![
        ("iIndex".to_string(), CallbackArg::Number(f64::from(p.character))),
        ("iUpgrade".to_string(), CallbackArg::Number(f64::from(p.upgrade))),
        ("iCostume".to_string(), CallbackArg::Number(f64::from(p.costume))),
    ];
    let args = vec![
        CallbackArg::Number(0.0),
        CallbackArg::Text("player".to_string()),
        CallbackArg::Table(config),
        CallbackArg::Bool(true),
        CallbackArg::Number(0.0),
    ];
    if !players.callbacks.fire(CallbackSlot::PlayerJoined(0), args) {
        boot_stop(format_args!("the player joined with no join callback bound"));
    }
}

/// A Lua error in the running game: the exe pops it off the Lua stack and drops it (`0x5A06B0`'s callers
/// read no result, `0x675E08..0x675E2C`), and the game goes on. The error is written once per context and
/// message (the message carries the Lua traceback: script and line) and counted ([`lua_error_counts`]).
pub(crate) fn lua_error(context: std::fmt::Arguments<'_>) {
    let line = context.to_string();
    let first = LUA_ERRORS.with(|m| {
        let mut m = m.borrow_mut();
        let n = m.entry(line.clone()).or_insert(0);
        *n += 1;
        *n == 1
    });
    if first {
        eprintln!("[script] error (the game goes on): {line}");
    }
}

thread_local! {
    static LUA_ERRORS: RefCell<std::collections::BTreeMap<String, u64>> = const { RefCell::new(std::collections::BTreeMap::new()) };
}

/// Every script error [`lua_error`] met on this thread and how many times, most frequent first.
pub fn lua_error_counts() -> Vec<(String, u64)> {
    let mut v: Vec<(String, u64)> = LUA_ERRORS.with(|m| m.borrow().iter().map(|(k, n)| (k.clone(), *n)).collect());
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v
}

/// A start that leaves nothing to run (an unknown hero, an unreadable save, no level script queued, no
/// player-join callback after the boot settled) ends with its message: there is no script left to carry the
/// game on. A script error inside a running boot is a [`lua_error`], not this.
fn boot_stop(context: std::fmt::Arguments<'_>) -> ! {
    eprintln!("\n[script] the start cannot go on: {context}");
    let _ = std::io::Write::flush(&mut std::io::stderr());
    panic!("boot cannot continue: {context}");
}

/// The script-event update's GUI checkers, run once per script update after the event pump: for each
/// owner with a `GuiHealthUpdate` or `GuiAmmoUpdate` handler, observe the port's data and post to a
/// handler only when its own record differs (`FUN_005EEAE0`, `FUN_005EE1E0`); for each owner with a
/// `GuiReticleUpdate` handler, run the exe's update on the handler's record, which says whether to post
/// (`FUN_005EF140`).
///
/// Script errors raised in here are logged and the frame goes on ([`lua_error`]).
pub fn pump_gui_checkers(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>, dt: f32) {
    use mercs2_script::GuiEvent;
    host.borrow().sync_player_seats();
    for owner in sh.gui_owners(GuiEvent::ReticleUpdate) {
        let result = sh.update_gui_event(
            GuiEvent::ReticleUpdate,
            owner,
            &mut |record| host.borrow().gui_reticle_tick(owner, record, dt),
            &mut |record| Ok(mercs2_script::reticle_payload(record)),
        );
        if let Err(e) = result {
            lua_error(format_args!("GuiReticleUpdate (owner {owner:#x}): {e:?}"));
        }
    }
    for owner in sh.gui_owners(GuiEvent::WeaponEquippedUpdate) {
        let result = sh.update_gui_event(
            GuiEvent::WeaponEquippedUpdate,
            owner,
            &mut |record| host.borrow().gui_equipped_tick(record),
            &mut |record| host.borrow().gui_equipped_payload(owner, record),
        );
        if let Err(e) = result {
            lua_error(format_args!("GuiWeaponEquippedUpdate (owner {owner:#x}): {e:?}"));
        }
    }
    for owner in sh.gui_owners(GuiEvent::HealthUpdate) {
        let host = host.clone();
        let result = sh.check_gui_event(GuiEvent::HealthUpdate, owner, &mut |record| host.borrow().gui_health_observation(owner, record));
        if let Err(e) = result {
            lua_error(format_args!("GuiHealthUpdate (owner {owner:#x}): {e:?}"));
        }
    }
    for owner in sh.gui_owners(GuiEvent::MinimapUpdate) {
        let result = sh.check_gui_event(GuiEvent::MinimapUpdate, owner, &mut |record| host.borrow().gui_minimap_observation(owner, record));
        if let Err(e) = result {
            lua_error(format_args!("GuiMinimapUpdate (owner {owner:#x}): {e:?}"));
        }
    }
    for owner in sh.gui_owners(GuiEvent::VehicleNameUpdate) {
        let seen = host.borrow().gui_vehicle_name_observation(owner);
        if let Err(e) = sh.check_gui_event(GuiEvent::VehicleNameUpdate, owner, &mut |_| seen.clone()) {
            lua_error(format_args!("GuiVehicleNameUpdate (owner {owner:#x}): {e:?}"));
        }
    }
    let damage = std::mem::take(&mut host.borrow_mut().pending_damage_seen);
    for owner in sh.gui_owners(GuiEvent::PlayerReceiveDamage) {
        for m in &damage {
            let Some(args) = host.borrow().gui_damage_payload(owner, m) else { continue };
            if let Err(e) = sh.fire_gui_event(GuiEvent::PlayerReceiveDamage, Some(owner), &args) {
                lua_error(format_args!("GuiPlayerReceiveDamage (owner {owner:#x}): {e:?}"));
            }
        }
    }
    for owner in sh.gui_owners(GuiEvent::AmmoUpdate) {
        let seen = host.borrow().gui_ammo_observation(owner);
        if let Err(e) = sh.check_gui_event(GuiEvent::AmmoUpdate, owner, &mut |_| seen.clone()) {
            lua_error(format_args!("GuiAmmoUpdate (owner {owner:#x}): {e:?}"));
        }
    }
}

/// The object-death queue's record capacity (`cmp eax, 0x400` at `0x004D516E`).
pub const OBJECT_DEATH_CAPACITY: usize = 0x400;
/// The records one walk of the event manager fetches (`mov eax, 0xAA` at `0x005EB8B1`).
pub const OBJECT_DEATH_FETCH: usize = 0xAA;

/// What a script asked of a person (`Human.SetState` / `Knockdown` / `DoAction`), for the game to do in order
/// ([`GameScriptHost::take_human_commands`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HumanCommand {
    /// The setter `0x68CC00(stance, action)` of `guid`'s HumanStateMachine (`0x5BD850`).
    SetState { guid: u64, stance: u32, action: u32 },
    /// The setter with (Upright `0x12C07B18`, Knockdown `0x9C9F3F13`) (`0x5BD94D`); the duration is already in RTHuman `+0x38`.
    Knockdown { guid: u64 },
    /// The message `{guid, event, 0}` into the AI message ring (`0x5BD3F2` → `0x423D10`).
    Action { guid: u64, event: u32 },
    /// `0x5BD450`: the params write and the post, run where the world is ([`crate::emote::human_emote`]).
    Emote { guid: u64, call: crate::emote::EmoteCall },
}

/// The name hash an argument reader `0x59FB00` makes (`0x824270`); 0 for an absent (empty) argument, which the reader
/// answers as no argument.
fn human_name_hash(name: &str) -> u32 {
    if name.is_empty() { 0 } else { pandemic_hash_m2(name) }
}

/// `FUN_00526220`: the bit a reason's name hash (`pandemic_hash_m2`) sets in an `RtDamageFlags` word. Every other hash,
/// and no reason (hash 0), is bit 1. The names: `Support` `0x04C0F966`, `MrxState` `0x44568127`, `HQ` `0x4496F668`,
/// `Survival` `0x22FF335F`, `Fanfare` `0x3AF84ADC`, `Hijack` `0xAC892801`; `0x06BE1ABF` (2), `0xC6E8AFA8` (4),
/// `0xD1247BFB` (8) and `0x7CA6560D` (`0x400`) are hashes of names no shipped script passes.
pub fn damage_flag_mask(reason: Option<&str>) -> u16 {
    match reason.map_or(0, mercs2_formats::hash::pandemic_hash_m2) {
        0x06BE_1ABF => 0x2,
        0xC6E8_AFA8 => 0x4,
        0xD124_7BFB => 0x8,
        0x22FF_335F => 0x10,
        0x3AF8_4ADC => 0x20,
        0x04C0_F966 => 0x40,
        0xAC89_2801 => 0x80,
        0x4496_F668 => 0x100,
        0x4456_8127 => 0x200,
        0x7CA6_560D => 0x400,
        _ => 0x1,
    }
}

/// Advance the resident script host one fixed step: pump the Lua event/timer system (`Event.__pump(dt)`)
/// so `TimerRelative` fires and posted events dispatch. A no-op if `Event`/`__pump` aren't present.
///
/// Script errors raised in here are logged and the frame goes on ([`lua_error`]).
pub fn pump_resident(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>, dt: f32) {
    // Seat transitions from last tick's `Vehicle.Enter`/`Vehicle.Exit`. The drain is bound to a local
    // first: these callbacks reenter the host freely (`EnsureHeroesInBoat` → `AssetsLoaded` → the
    // whole mission-flow cascade), and a live `RefMut` would panic.
    //
    // Looped until empty, not drained once: a seat handler may seat somebody else — `vzacon001.lua`'s
    // `_PutPlayersInBoat` seats both heroes, and `EnsureHeroesInBoat` only advances once the LAST one
    // is in. Draining a single batch would leave the second transition to the following tick and, in a
    // pump that runs a bounded number of times, could strand the gate.
    // Bounded: a handler that seats somebody on every fire (a swap loop, or a persistent handler
    // re-entering its own vehicle) would otherwise spin the frame forever. Eight rounds is far above
    // any real cascade — the deepest shipped one is two heroes into one boat — and hitting the cap is
    // reported rather than silently truncated, because a silent cap here looks exactly like a gate that
    // never fired.
    const MAX_SEAT_CASCADE: usize = 8;
    drain_alarm_queue(sh, host);
    // The winch owners' posts `0x4463E0` (`Event.ObjectWinched`) and their sounds (`0x423AC0`).
    let winches = host.borrow().winches.clone();
    if let Some(winches) = winches {
        let events = std::mem::take(&mut winches.borrow_mut().events);
        for e in events {
            match e {
                mercs2_vehicle::winch::WinchEvent::Winched { owner, cargo, kind } => {
                    if let Err(e) = sh.fire_object_winched(u64::from(owner), u64::from(cargo), kind) {
                        lua_error(format_args!("ObjectWinched callback (owner {owner:#x} cargo {cargo:#x} kind {kind}): {e:?}"));
                    }
                }
                mercs2_vehicle::winch::WinchEvent::Sound { owner, sound } => {
                    host.borrow_mut().note_winch_sound(owner, sound);
                }
            }
        }
    }
    for round in 0..MAX_SEAT_CASCADE {
        let seat_events = host.borrow_mut().take_pending_seat_events();
        if seat_events.is_empty() {
            break;
        }
        for (occupant, vehicle, seat, action) in seat_events {
            if let Err(e) = sh.fire_object_in_seat(occupant, vehicle, &seat, action) {
                lua_error(format_args!("seat callback (occupant {occupant:#x} {action}): {e:?}"));
            }
        }
        if round == MAX_SEAT_CASCADE - 1 && !host.borrow().pending_seat_events.is_empty() {
            println!(
                "[script] WARNING: seat-event cascade still producing after {MAX_SEAT_CASCADE} rounds; \
                 the remainder runs next tick. Suspect a handler that re-seats on every fire."
            );
        }
    }

    let over = std::mem::take(&mut host.borrow_mut().pending_orders_over);
    for (guid, order, done) in over {
        if let Err(e) = sh.fire_order_over(u64::from(guid), order, done) {
            lua_error(format_args!("Ai.Goal callback (order {order} of {guid:#x}): {e:?}"));
        }
    }

    // The object-death queue's records, taken by the event walk's category 2 (`0x005EB872`: up to 0xAA records of the
    // queue per walk; each registration's test `0x005F1960` and fire `0x005F19B0`). The records posted by the handlers
    // run here wait for the next walk.
    // Taken first: the host borrow ends before the callbacks run, and a callback reads the host (filters, labels).
    let deaths = host.borrow_mut().take_pending_object_deaths(OBJECT_DEATH_FETCH);
    for [guid, word4, word8] in deaths {
        if let Err(e) = sh.fire_object_death(u64::from(guid), word4, word8) {
            lua_error(format_args!("ObjectDeath callback (object {guid:#x}): {e:?}"));
        }
    }

    // Poll the layer request tracker (firing completed requests' callbacks) THEN pump timers and the
    // polled conditions (`Event.ObjectHibernation` among them), so the MrxLayerManager fulfilment, the
    // gameplay-setup signal it triggers and the awake-gates it arms advance each tick. Both are called
    // from here, with no Lua frame above them, as retail's script update calls them.
    // The script update walks the script queue and answers the queued `dynamic_import`s before the
    // layer poll and the event pump (`FUN_005A2BC0`: the walk, `0x005A1FA0`, then `0x005A28F0`;
    // `FUN_005A1890` pumps events after it).
    if let Err(e) = sh.pump_scripts() {
        lua_error(format_args!("script update: {e:?}"));
    }
    // `0x5A18A8..0x5A18D7`: the save manager's `+0xC3E` (the unloading's third step sets it) calls the master's
    // `ResetSingleton()` by name and is cleared.
    if std::mem::take(&mut host.borrow_mut().save.unloading) {
        println!("[unported] 0x005A18D2 the master's reset is followed by 0x5151A0 on [0x1175DBC] (owner: unassigned)");
        let master = EngineHost::sys_master_script_name(&*host.borrow()).to_ascii_lowercase();
        let reset = || -> mercs2_script::mercs2_luac::rt::Result<()> {
            let modules: mercs2_script::mercs2_luac::rt::Table = sh.lua().globals().get("_MODULES")?;
            let Some(env) = modules.raw_get::<Option<mercs2_script::mercs2_luac::rt::Table>>(master.as_str())? else { return Ok(()) };
            let Ok(f) = env.get::<mercs2_script::mercs2_luac::rt::Function>("ResetSingleton") else { return Ok(()) };
            f.call::<()>(env)
        };
        if let Err(e) = reset() {
            lua_error(format_args!("{master}.ResetSingleton: {e:?}"));
        }
    }
    service_required_assets(sh, host);
    // The asset callback table's poll (`0x5A28F0`), with the layer requests and before the event pump.
    if let Err(e) = crate::asset_requests::pump(sh.lua()) {
        lua_error(format_args!("asset request poll: {e:?}"));
    }
    if let Err(e) = sh.poll_layer_requests() {
        lua_error(format_args!("layer request poll: {e:?}"));
    }
    if let Err(e) = sh.pump_events(dt) {
        lua_error(format_args!("event pump: {e:?}"));
    }
    pump_gui_checkers(sh, host, dt);

    // The sound banks the scripts asked for, read from the level's WAD stack, so their completion
    // callbacks fire in the pump below.
    if let Err(e) = host.borrow_mut().serve_sound_banks() {
        lua_error(format_args!("sound banks: {e}"));
    }

    // Then the engine-completed callbacks: movie ends, boundary crossings, PDA/satellite, disguise.
    // Without this the retained closures are never invoked and anything waiting on one hangs — which is
    // what kept the world-load machine parked in `STATE_WAITFORGAME` behind the intro cinematic.
    let shared: mercs2_script::SharedHost = host.clone();
    if let Err(e) = sh.pump_callbacks(&shared, dt) {
        lua_error(format_args!("callback pump: {e:?}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Vehicle.OpenDoor(veh, "pivot")` and `Vehicle.CloseDoor` put `{0 / 1, vehicle, hash("pivot"), 0}` on the door ring, where
    /// the door controllers' drain takes them in order; the sound drain's copy still holds them (types 0 and 1 are not its).
    #[test]
    fn lua_door_calls_post_on_the_door_ring() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap_or_else(|e| panic!("{e}"));
        sh.register_engine(host.clone()).unwrap_or_else(|e| panic!("{e}"));
        sh.lua().globals().set("uVehicle", mercs2_script::Guid(0x4000_0001)).unwrap_or_else(|e| panic!("{e}"));
        sh.eval::<()>("Vehicle.OpenDoor(uVehicle, \"pivot\") Vehicle.CloseDoor(uVehicle, \"pivot\")").unwrap_or_else(|e| panic!("{e}"));
        let pivot = pandemic_hash_m2("pivot");
        let got = host.borrow_mut().take_door_commands();
        let want: Vec<_> = [0, 1].into_iter().map(|kind| mercs2_anim::bone_controllers::DoorMessage { kind, entity: 0x4000_0001, name: pivot, flag: 0 }).collect();
        assert_eq!(got, want);
        assert!(host.borrow_mut().take_door_commands().is_empty(), "taken once");
    }

    /// With no streaming world attached there are no rows and no seats, so the two world reads answer what no row
    /// answers: the distance default -1.0 (`DAT_00DFDB5C`) and a nil driver. Each prints its own line; neither panics.
    #[test]
    fn world_reads_without_a_streaming_world_answer_no_row() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap_or_else(|e| panic!("{e}"));
        sh.register_engine(host.clone()).unwrap_or_else(|e| panic!("{e}"));
        sh.lua().globals().set("uTemplate", mercs2_script::Guid(0x8000_232D)).unwrap_or_else(|e| panic!("{e}"));
        sh.lua().globals().set("uVehicle", mercs2_script::Guid(0x4000_0001)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(sh.eval::<Option<f32>>("return Object.GetHibernationDistance(uTemplate)").unwrap(), Some(-1.0));
        assert_eq!(sh.eval::<mercs2_script::Guid>("return Vehicle.GetDriver(uVehicle)").unwrap().raw(), 0);
    }

    /// The boot save of a vendored retail `.profile` (`mercs2_formats::game_paths::SAVE_FIXTURES`).
    fn fixture_save(name: &str) -> BootSaveState {
        let path = mercs2_formats::game_paths::save_fixtures().join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let profile = mercs2_formats::save::parse(&bytes).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
        BootSaveState::from_profile(&profile).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// The loadout's render-object read `FUN_00649C60` (`0x00527203`): a weapon key with a RuntimeSceneObject record
    /// answers its `+0x34`; one without answers 0 (`0x00649CA5`), the attach's "no render object" (`0x0052720A`).
    #[test]
    fn the_loadout_render_object_is_none_without_a_record() {
        use mercs2_combat::inventory::LoadoutHost;
        let mut sh = GameScriptHost::new("vz");
        let mut ecs = World::new();
        let (with, without) = (ecs.spawn(()), ecs.spawn(()));
        let (guids, links, players) = (sh.guids.clone(), sh.links.clone(), sh.player.clone());
        {
            let mut gm = guids.borrow_mut();
            gm.bind(0x4000_0010, with);
            gm.bind(0x4000_0011, without);
            let record = mercs2_core::RuntimeSceneObject {
                pos: [0.0; 3],
                stamp: 4,
                quat: [0.0, 0.0, 0.0, 1.0],
                wake_radius: 0,
                model_instance: 0x66,
                render_object: 0x55,
                render_countdown: 0,
            };
            gm.insert_runtime_scene(0x4000_0010, record);
        }
        let roster = players.borrow();
        let queue = sh.delete_queue.clone();
        let host = ScriptLoadout {
            guids: &guids,
            events: &mut sh.weapon_events,
            full_logged: &mut sh.weapon_events_full_logged,
            fire_reported: &sh.loadout_fire_reported,
            players: &roster,
            links: &links,
            stream: None,
            delete_queue: &queue,
        };
        assert_eq!(host.render_object(with), Ok(Some(0x55)));
        assert_eq!(host.render_object(without), Ok(None), "no record: 0");
    }

    /// A gated loadout call while the holder's RuntimeInventory `+0x20` holds its gun (the trigger held): the
    /// mounted-weapon gate (`0x0052841C..0x00528465`) is reported once and answers false, so the call returns with the
    /// record unchanged and the game goes on (user rule 2026-12-05), as retail does for a weapon that is not reloading.
    #[test]
    fn a_loadout_call_with_a_gun_in_use_that_is_not_reloading_returns_unchanged() {
        use mercs2_combat::components::RuntimeInventory;
        let mut sh = GameScriptHost::new("vz");
        let mut ecs = World::new();
        let (gun, other) = (ecs.spawn(()), ecs.spawn(()));
        let start = RuntimeInventory { equipped_primary: Some(gun), weapon_in_use: Some(gun), ..RuntimeInventory::default() };
        let holder = ecs.spawn((start.clone(),));
        let (guids, links, players) = (sh.guids.clone(), sh.links.clone(), sh.player.clone());
        {
            let mut gm = guids.borrow_mut();
            gm.bind(0x4000_0001, gun);
            gm.bind(0x4000_0002, other);
            gm.bind(0x4000_0000, holder);
        }
        let roster = players.borrow();
        let queue = sh.delete_queue.clone();
        let mut host = ScriptLoadout {
            guids: &guids,
            events: &mut sh.weapon_events,
            full_logged: &mut sh.weapon_events_full_logged,
            fire_reported: &sh.loadout_fire_reported,
            players: &roster,
            links: &links,
            stream: None,
            delete_queue: &queue,
        };
        for _ in 0..2 {
            assert_eq!(mercs2_combat::inventory::select_primary(&mut ecs, &mut host, holder, Some(other)), Ok(()));
            assert_eq!(*ecs.get::<&RuntimeInventory>(holder).unwrap(), start, "the gated call changes nothing");
        }
        assert_eq!(mercs2_combat::inventory::equip_primary(&mut ecs, &mut host, holder, other, true), Ok(()));
        assert_eq!(*ecs.get::<&RuntimeInventory>(holder).unwrap(), start, "the gated call changes nothing");
        // negative: with no weapon in use the gate is not asked (nothing reported); the select of the primary it already
        // holds then returns at 0x527B01
        ecs.get::<&mut RuntimeInventory>(holder).unwrap().weapon_in_use = None;
        assert_eq!(mercs2_combat::inventory::select_primary(&mut ecs, &mut host, holder, Some(gun)), Ok(()));
    }

    /// A named, awake, realized world object the way a layer load and its activation leave one: a
    /// SceneObject row at `pos`, its name in the name index, and an entity carrying its `Transform`.
    fn place_named(host: &Rc<RefCell<GameScriptHost>>, world: &Rc<RefCell<World>>, key: u32, name: &str, pos: [f32; 3]) -> (u64, Entity) {
        let e = world.borrow_mut().spawn((Transform::from_translation(pos.into()),));
        let guids = host.borrow().guids();
        let mut gm = guids.borrow_mut();
        gm.set_scene(key, mercs2_core::SceneRow { pos, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
        gm.register_name(pandemic_hash_m2(name), key);
        gm.bind(key, e);
        (u64::from(key), e)
    }

    /// GAP-2 regression, first half: the pre-boot hero possession (`hero_key`) carries the identity
    /// label `MrxUtil.GetCharacterIdentity` (`mrxutil.lua:649`) tests, before any spawn. Also pins the
    /// `jen → jennifer` fold — the reimpl's short base name vs the label the retail Lua tests. The
    /// spawned hero's half is the retail test `the_spawned_hero_carries_its_identity_label`.
    #[test]
    fn hero_identity_label_is_stamped_before_the_spawn() {
        for (hero, label) in [("mattias", "mattias"), ("chris", "chris"), ("jen", "jennifer")] {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            host.borrow_mut().set_boot_context(hero);
            let pre = host.borrow().hero_key();
            assert!(
                host.borrow().object_has_label(pre, label),
                "{hero}: the pre-boot hero must carry the identity label {label} before the spawn"
            );
        }
    }

    /// Mint a handle from a literal, for tests that need a **known** guid on both sides — e.g.
    /// asserting `host.faction.accumulator(777)` after driving Lua that names 777.
    ///
    /// Scripts never do this. The engine hands handles out (`Pg.GetGuidByName`,
    /// `Player.GetLocalCharacter`) and they cross as lightuserdata; `mercs2_script::Guid` refuses to
    /// read one out of a number, because this VM's `lua_Number` is f32 and cannot carry a handle
    /// above 2^24 without aliasing a different object. Every literal below is small enough to be exact
    /// in f32, so minting one here is a faithful stand-in for an engine-supplied handle.
    fn install_guid_helper(sh: &ScriptHost) {
        let f = sh
            .lua()
            .create_function(|_, n: f64| {
                // The literal arrives through a Lua number, i.e. f32. Above 2^24 that silently
                // rounds — `__guid(0x1000_0001)` would mint 0x1000_0000 and quietly fail to match
                // the handle the host fires with. Refuse instead: a test needing a real-range guid
                // must use `set_guid`, which never crosses a number.
                assert!(
                    n.abs() < (1u64 << 24) as f64,
                    "__guid({n}) is beyond f32's exact integer range — use set_guid() instead"
                );
                Ok(mercs2_script::Guid(n as u64))
            })
            .unwrap();
        sh.lua().globals().set("__guid", f).unwrap();
    }

    /// Bind a handle to a Lua global directly, without it ever being a number.
    ///
    /// This is how the engine really gives a script a handle, and the only way to carry one at or
    /// above 2^24 — which every runtime key is (`mercs2_core::RUNTIME_KEY_BASE` = 2^30).
    #[allow(dead_code)]
    fn set_guid(sh: &ScriptHost, name: &str, g: u64) {
        sh.lua().globals().set(name, mercs2_script::Guid(g)).unwrap();
    }

    /// The audio system is wired in: real game `Sound.*` Lua drives the live `crate::audio::AudioEngine`
    /// through the `EngineHost` forwarding (not a test double). `SetDynamicMusic`/`IsDynamicMusic`
    /// round-trip deterministically; an unknown cue (no sounddb) returns nil, faithful to the exe.
    #[test]
    fn game_lua_sound_drives_real_audio_engine() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        let dyn_on: bool = sh
            .eval("Sound.SetDynamicMusic(true); return Sound.IsDynamicMusic()")
            .unwrap();
        assert!(dyn_on, "SetDynamicMusic/IsDynamicMusic must round-trip through the real AudioEngine");
        assert!(host.borrow().audio.borrow().is_dynamic_music());

        // The music tables take the arguments `mrxmusic.lua:_InitializeFreeplay` passes: states and
        // transitions land in the region `AddFactionMusic` made current, the cue binds to the state.
        sh.exec(
            r#"Sound.AddFactionMusic("freeplay_city")
               Sound.AddMusicState("explore", 30, 0, 0, 15, 0)
               Sound.AddMusicState("pause", 0, -1, 0.25, 0, 2, 0.5)
               Sound.AddMusicTransition("explore", "pause", 1, 3, 0)
               Sound.BindMusicCue("mu_nomission_city_explore_01", "explore")"#,
            "@ms",
        )
        .unwrap();
        {
            let h = host.borrow();
            let audio = h.audio.borrow();
            let explore = audio.music.state("explore").expect("explore is declared");
            assert_eq!(explore.params.p1, 30.0);
            assert_eq!(explore.params.p4, 15.0);
            assert_eq!(explore.cues, vec![mercs2_formats::hash::pandemic_hash_m2("mu_nomission_city_explore_01")]);
            assert_eq!(explore.transitions.len(), 1);
            let pause = audio.music.state("pause").expect("pause is declared").params;
            assert_eq!((pause.p2, pause.p3, pause.p5, pause.p6), (-1, 0.25, 2, 0.5));
        }
        // An argument the exe reads as a number and that is not one is an argument error.
        assert!(sh.exec(r#"Sound.AddMusicState("bad")"#, "@ms").is_err());

        // CueSound with no bank loaded → nil (faithful); the forwarding is exercised regardless.
        // `Sound.CueSound(uEmitter, sCue)` — the emitter is arg 1 (118 shipped call sites); a cue-only
        // call raises now that handles are typed.
        let cue_nil: bool = sh.eval(r#"return Sound.CueSound(0, "ui_confirm") == nil"#).unwrap();
        assert!(cue_nil, "unknown cue with no sounddb loaded returns nil");

        // Bank load/unload drives the REAL BankManager (slot table + 64-in-flight throttle): the request
        // is accepted (a slot is taken). Residency completes across frames via the streaming callback
        // (async, not driven here); the observable Lua contract is the accepted-bool.
        let loaded: bool = sh.eval(r#"return Sound.LoadSoundBank("weapons")"#).unwrap();
        assert!(loaded, "LoadSoundBank is accepted by the BankManager");
        let unloaded: bool = sh.eval(r#"return Sound.UnloadBank("weapons")"#).unwrap();
        assert!(unloaded, "UnloadBank releases the slot");
        // Category pitch drives the real mixer: SetCategoryPitch queues a change the engine tick applies
        // (length 0 ⇒ snaps in one tick).
        sh.exec(r#"Sound.SetCategoryPitch("sfx", 1.5, 0.0)"#, "@p").unwrap();
        host.borrow().audio.borrow_mut().tick(1.0 / 60.0);
        assert_eq!(host.borrow().audio.borrow().get_category_pitch("sfx"), 1.5);
    }

    /// `Sound.CueSound(uGuid, sCue)` plays the cue on that object: the guid reaches the audio engine
    /// as the cue's emitter object, whose emitter starts at the object's live position, at rest. Each
    /// frame `update_sound_emitters` moves it with the object — finite-difference velocity, jitter
    /// drawn from the host's game-wide random state (four draws).
    #[test]
    fn cue_sound_plays_on_the_objects_emitter_and_follows_it() {
        use crate::audio::encode::{encode_bank, BankSpec, CueSpec, GroupParams, Pcm16, UI_PDA_OPEN_CUE, UI_PDA_OPEN_GROUP};
        use crate::audio::{Holder, SoundDb};
        use mercs2_core::glam::Vec3;

        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let start = Vec3::new(10.0, 0.0, 20.0);
        let (guid, e) = place_named(&host, &world, 0x000A_0001, "test_car", start.to_array());

        // A bank with one positional cue (group `+0x14` set) long enough to outlive the test.
        let enc = encode_bank(&BankSpec {
            name: "mod_emit".into(),
            hash: pandemic_hash_m2("mod_emit"),
            cues: vec![CueSpec {
                name: "mod_engine".into(),
                guid: pandemic_hash_m2("mod_engine"),
                category: "sfx".into(),
                sound_id: pandemic_hash_m2("mod_engine"),
                clip_hash: pandemic_hash_m2("mod_engine"),
                pcm: Pcm16 { channels: 1, sample_rate: 22050, samples: vec![1000; 22050 * 4] },
                group: GroupParams { unknown_14: 1, ..UI_PDA_OPEN_GROUP },
                cue: UI_PDA_OPEN_CUE,
            }],
        })
        .unwrap();
        let audio = host.borrow().audio();
        {
            let mut a = audio.borrow_mut();
            a.set_sounddb(SoundDb::parse(&enc.sounddb).unwrap());
            a.load_soundbank(&enc.soundbank).unwrap();
            a.load_wavebank(&enc.wavebank).unwrap();
        }

        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        let played: bool =
            sh.eval(r#"return Sound.CueSound(Pg.GetGuidByName("test_car"), "mod_engine") ~= nil"#).unwrap();
        assert!(played, "the cue starts");
        let em = audio.borrow().object_emitter(guid).expect("the guid has an emitter record");
        assert_eq!(audio.borrow().emitter(em), Some(Holder::at(start)), "at the object's position, at rest");

        // The object moves 1 m along −Z in a 0.1 s frame.
        world.borrow().get::<&mut Transform>(e).unwrap().translation = Vec3::new(10.0, 0.0, 19.0);
        let rng = host.borrow().game_rng();
        assert_eq!(*rng.borrow(), Lcg::game(), "nothing has drawn from the game-wide state yet");
        host.borrow().update_sound_emitters(0.1);
        let h = audio.borrow().emitter(em).unwrap();
        assert!((h.position - Vec3::new(10.0, 0.0, 19.0)).length() < 0.001, "{:?}", h.position);
        assert!((h.velocity.z + 10.0).abs() < 0.01 && h.velocity.x.abs() < 0.01, "{:?}", h.velocity);
        let mut reference = Lcg::game();
        for _ in 0..4 {
            reference.next_unit();
        }
        assert_eq!(*rng.borrow(), reference, "the jitter took four draws from the game-wide state");
    }

    /// Every way a script asks for a sound that does not play is recorded under the cue's name.
    #[test]
    fn a_script_sound_that_does_not_play_is_recorded_by_name() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        sh.exec(
            r#"Sound.CueSound(0, "mod_fx"); Sound.CueSound(0, "mod_fx"); Sound.CueAmbience("mod_amb"); VO.Cue(0, "mod_vo", function() end, {}, 2, false)"#,
            "@sounds",
        )
        .unwrap();
        let recorded = host.borrow().audio.borrow().unplayed();
        let count = |name: &str| recorded.iter().find(|u| u.name.as_deref() == Some(name)).map(|u| u.count);
        assert_eq!((count("mod_fx"), count("mod_amb"), count("mod_vo")), (Some(2), Some(1), Some(1)));
        assert_eq!(recorded.len(), 3);
    }

    /// `Sound.TestCueSound(sCue)` (`FUN_005E0DB0`) takes only the cue name and plays it on the local
    /// player's attached character (`FUN_006CD960(0)` → `FUN_006CDAF0` → `+0x20`), returning nothing;
    /// with no character attached it starts nothing.
    #[test]
    fn test_cue_sound_plays_on_the_local_character() {
        use crate::audio::encode::{encode_bank, BankSpec, CueSpec, GroupParams, Pcm16, UI_PDA_OPEN_CUE, UI_PDA_OPEN_GROUP};
        use crate::audio::{Holder, SoundDb};
        use mercs2_core::glam::Vec3;

        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let at = Vec3::new(-4.0, 1.0, 8.0);
        let (character, _) = place_named(&host, &world, 0x000A_0002, "test_hero", at.to_array());
        mercs2_player::possession::attach_to_character(
            &mut host.borrow_mut().player_mut().roster,
            0,
            character,
            mercs2_player::CheatFlags::default(),
        );

        let enc = encode_bank(&BankSpec {
            name: "mod_test".into(),
            hash: pandemic_hash_m2("mod_test"),
            cues: vec![CueSpec {
                name: "mod_test_cue".into(),
                guid: pandemic_hash_m2("mod_test_cue"),
                category: "sfx".into(),
                sound_id: pandemic_hash_m2("mod_test_cue"),
                clip_hash: pandemic_hash_m2("mod_test_cue"),
                pcm: Pcm16 { channels: 1, sample_rate: 22050, samples: vec![1000; 22050] },
                group: GroupParams { unknown_14: 1, ..UI_PDA_OPEN_GROUP },
                cue: UI_PDA_OPEN_CUE,
            }],
        })
        .unwrap();
        let audio = host.borrow().audio();
        {
            let mut a = audio.borrow_mut();
            a.set_sounddb(SoundDb::parse(&enc.sounddb).unwrap());
            a.load_soundbank(&enc.soundbank).unwrap();
            a.load_wavebank(&enc.wavebank).unwrap();
        }

        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        // The join's bind (`mrxplayer.lua:193`): only a bound player is local (`FUN_006CD960`).
        sh.exec("Player.BindToLocal(0, 0)", "@join").unwrap();
        let returned: i64 = sh.eval(r##"return select("#", Sound.TestCueSound("mod_test_cue"))"##).unwrap();
        assert_eq!(returned, 0, "the shim returns no value");
        let em = audio.borrow().object_emitter(character).expect("the cue is on the local character's record");
        assert_eq!(audio.borrow().emitter(em), Some(Holder::at(at)), "at the character's position, at rest");

        // Detached: no character, nothing is started (not even 2D).
        audio.borrow_mut().stop_and_flush_all_sounds();
        audio.borrow_mut().update_object_emitters(0.1, &mut Lcg::game(), |_| None);
        mercs2_player::possession::detach_from_character(&mut host.borrow_mut().player_mut().roster, 0);
        sh.exec(r#"Sound.TestCueSound("mod_test_cue")"#, "@t").unwrap();
        audio.borrow_mut().tick(0.1);
        assert_eq!(audio.borrow().pool.iter_active().count(), 0, "no cue started");
        assert_eq!(audio.borrow().object_emitter(character), None);
    }

    /// The `Ai.*` order/faction/spawner surface is WIRED to real mechanisms (not no-ops): game Lua
    /// drives `crate::ai::AiWorld` (the ring), `crate::faction::FactionWorld` (the mood bridge), and the
    /// infraction-multiplier gate — asserted on the live host state the bindings forwarded into.
    #[test]
    fn game_lua_ai_drives_ring_and_faction() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // Order verb (table form) posts to the recovered 1024-slot action ring.
        sh.exec(r#"Ai.Anchor({AIGuid = __guid(0x1000), AnchorRadius = 0})"#, "@ai").unwrap();
        sh.exec(r#"Ai.Goal(__guid(0x1000), "Attack")"#, "@ai").unwrap();
        assert_eq!(host.borrow().ai.borrow().bus.len(), 1, "an order posts to the ring, a goal does not");

        // Faction: a scripted infraction accrues into the mood accumulator...
        let faction: i64 = 777;
        sh.exec(&format!("Ai.AddInfraction(__guid(1), __guid({faction}), 100)"), "@ai").unwrap();
        assert!(!host.borrow().faction.accumulator(faction as u32).is_empty(), "AddInfraction accrues mood");

        // ...and SetInfractionMultiplier(0) DISABLES further infractions for that faction (shipped
        // gurcon002 pattern): a second faction at multiplier 0 stays empty.
        let quiet: i64 = 888;
        sh.exec(&format!("Ai.SetInfractionMultiplier(__guid({quiet}), 0); Ai.AddInfraction(__guid(1), __guid({quiet}), 100)"), "@ai").unwrap();
        assert!(host.borrow().faction.accumulator(quiet as u32).is_empty(), "multiplier 0 ignores infractions");

        // SetAttitude writes the directed relation the faction manager (and AI matrix) hold.
        sh.exec("Ai.SetAttitude(__guid(777), __guid(42), -100)", "@ai").unwrap();
        assert_eq!(host.borrow().faction.get_relation(777, 42), -100);
        assert_eq!(host.borrow().ai.borrow().get_relation(777, 42), -100);
    }

    /// One `AiWorld` for the Lua surface and the per-frame tick: a relation the game's `Ai.*` Lua sets
    /// through the host is the relation the runtime built from [`GameScriptHost::ai_world`] reads.
    #[test]
    fn runtime_ticks_the_ai_state_lua_drives() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let rt = crate::runtime::GameRuntime::new(host.borrow().audio(), host.borrow().ai_world(), host.borrow().population_world(), host.borrow().guids());

        sh.exec("Ai.SetAttitude(__guid(777), __guid(42), -100)", "@ai").unwrap();
        assert_eq!(rt.ai.borrow().get_relation(777, 42), -100, "the runtime reads the relation Lua set");
        assert!(Rc::ptr_eq(&rt.ai, &host.borrow().ai_world()), "one AiWorld, shared");
    }

    /// One `PopulationWorld` for the Lua surface and the per-frame tick: a spawner state the game's
    /// `Ai.TweakAttachedSpawners` Lua writes through the host is the state of the spawner the runtime
    /// built from [`GameScriptHost::population_world`] ticks.
    #[test]
    fn runtime_ticks_the_population_lua_tweaks() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let (audio, ai, population) = (host.borrow().audio(), host.borrow().ai_world(), host.borrow().population_world());
        let rt = crate::runtime::GameRuntime::new(audio, ai, population, host.borrow().guids());
        let choice = crate::population::UnitChoice { owner: 0x8000_0F00, unit_list: 0x8000_0100, weighting: 1 };
        let lists = std::collections::BTreeMap::from([(choice.unit_list, vec![mercs2_formats::unit_list::UnitListEntry { unit: 0x8000_0001, weight: 1 }])]);
        rt.population.borrow_mut().units = crate::population::UnitCatalog::new(lists, Default::default()).unwrap();
        rt.population.borrow_mut().spawners.register(crate::population::SimpleSpawner { choice, ..Default::default() }).unwrap();

        let touched: u32 = sh.eval(r#"return Ai.TweakAttachedSpawners(__guid(0x8000), {SpawnerState = "off"})"#).unwrap();
        assert_eq!(touched, 1, "the Lua call reaches the runtime's spawner");
        assert_eq!(rt.population.borrow().spawners.spawners()[0].state, 5, "the ticked spawner carries the state Lua set");
        assert!(Rc::ptr_eq(&rt.population, &host.borrow().population_world()), "one PopulationWorld, shared");
    }

    /// The `Vehicle.Hijack*`/`SetTurret*` surface is WIRED to the real `mercs2_vehicle` hijack FSM +
    /// turret aim (not no-ops): game Lua drives the lifecycle and the host state advances accordingly.
    #[test]
    fn game_lua_vehicle_hijack_and_turret() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        let veh: i64 = 0x2000;
        // Full happy-path lifecycle through Lua; each verb returns the resulting state name.
        let started: String = sh.eval(&format!("return Vehicle.HijackStart(__guid({veh}))")).unwrap();
        assert_eq!(started, "started");
        let done: String = sh
            .eval(&format!("Vehicle.SetHijackSuccess(__guid({veh})); return Vehicle.HijackComplete(__guid({veh}))"))
            .unwrap();
        assert_eq!(done, "complete");
        assert_eq!(host.borrow().vehicle_hijack_state(veh as u64), "complete");

        // Turret + rotor articulation lands on the host TurretAim.
        sh.exec(&format!("Vehicle.SetTurretYaw(__guid({veh}), 1.5); Vehicle.SpinHeli(__guid({veh}), true)"), "@v").unwrap();
        let aim = host.borrow().turrets.get(&(veh as u64)).copied().unwrap();
        assert_eq!(aim.yaw, 1.5);
        assert!(aim.rotor_spinning);

        // Cancel from a fresh vehicle returns to idle.
        let cancelled: String = sh
            .eval("Vehicle.HijackStart(__guid(0x3000)); return Vehicle.CancelHijack(__guid(0x3000))")
            .unwrap();
        assert_eq!(cancelled, "idle");

        // Seat occupancy + weapon restore land on real host state.
        sh.exec("Vehicle.EnterBySeatGuid(__guid(0x11), __guid(0x99))", "@v").unwrap();
        assert_eq!(host.borrow().human_seat(0x11), 0x99);
        sh.exec("Human.ForceExitSeatNoSnap(__guid(0x11))", "@v").unwrap();
        assert_eq!(host.borrow().human_seat(0x11), 0);
        sh.exec("Weapon.SetClipAmmo(__guid(0x88), 1); Vehicle.RestoreAmmo(__guid(0x88))", "@v").unwrap();
        assert_eq!(host.borrow().weapon_clip(0x88), host.borrow().weapon_max_clip(0x88));
    }

    /// The `Sys.Set*` config surface is WIRED to a real settings store: `Set*` ↔ `Get*` roundtrip
    /// through the host (not no-ops that drop the write).
    #[test]
    fn game_lua_sys_settings_roundtrip() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // Tutorials toggle roundtrips through Set→Get.
        let before: bool = sh.eval("return Sys.TutorialsEnabled()").unwrap();
        assert!(before, "default tutorials enabled");
        let after: bool = sh.eval("Sys.SetTutorialsEnabled(false); return Sys.TutorialsEnabled()").unwrap();
        assert!(!after, "SetTutorialsEnabled persisted");

        // Master-script name roundtrips (was aliased to level name; now a real settable field).
        let master: String = sh
            .eval(r#"Sys.SetMasterScriptName("mrxbootstrap"); return Sys.GetMasterScriptName()"#)
            .unwrap();
        assert_eq!(master, "mrxbootstrap");

        // Time scale + viewports land on the store.
        sh.exec("Sys.SetTimeScale(0.5); Sys.SetNumberOfViewports(2)", "@s").unwrap();
        assert_eq!(host.borrow().sys_time_scale(), 0.5);
        assert_eq!(host.borrow().settings.viewports, 2);
        // `0x5E4E70`: over 1 is 1; at or under 0.02 (its 5 ms step at most 1e-4) is 0; under 1e-4 is 0.
        for (v, stored) in [(3.0, 1.0), (0.02, 0.0), (0.021, 0.021), (0.00005, 0.0)] {
            sh.exec(&format!("Sys.SetTimeScale({v})"), "@s").unwrap();
            assert_eq!(host.borrow().time_scale(), stored, "SetTimeScale({v})");
        }
    }

    /// `Sys.StartSingleplayer` (`FUN_005E4C50`) starts only with a string or number in each of its first
    /// two arguments, and starts the level `Sys.SetLevelName` / `Sys.SetMasterScriptName` stored.
    #[test]
    fn start_singleplayer_needs_two_names_and_starts_the_stored_level() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();

        for call in ["Sys.StartSingleplayer()", r#"Sys.StartSingleplayer("dlc01")"#, r#"Sys.StartSingleplayer("dlc01", nil)"#, r#"Sys.StartSingleplayer({}, "dlc01")"#, r#"Sys.StartSingleplayer("dlc01", true)"#] {
            let r: Option<bool> = sh.eval(&format!("return {call}")).unwrap();
            assert_eq!(r, None, "{call} returns nil");
            assert!(!host.borrow().singleplayer_started(), "{call} starts nothing");
        }

        let r: Option<bool> = sh
            .eval(r#"Sys.SetLevelName("dlc01"); Sys.SetMasterScriptName("dlc01"); return Sys.StartSingleplayer("dlc01", "dlc01")"#)
            .unwrap();
        assert_eq!(r, Some(true));
        let h = host.borrow();
        assert!(h.singleplayer_started());
        assert_eq!(mercs2_script::EngineHost::get_level_name(&*h), "dlc01");
        assert_eq!(mercs2_script::EngineHost::sys_master_script_name(&*h), "dlc01");
        drop(h);

        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        let r: Option<bool> = sh.eval("return Sys.StartSingleplayer(1, 2)").unwrap();
        assert_eq!(r, Some(true), "numbers are names too");
    }

    /// `Net.DLCGetMountPoint` (PS3 `0x005370B8`) answers the folder the level's own files open from, the
    /// one `mercs2_formats::dlc_mount` installs a level's streams into.
    #[test]
    fn dlc_mount_point_is_the_running_levels_folder() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("dlc01")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host).unwrap();
        let r: String = sh.eval("return Net.DLCGetMountPoint()").unwrap();
        assert_eq!(r, mercs2_formats::dlc_mount::mount_point("dlc01"));
        assert_eq!(r, "DLC\\dlc01");
    }

    /// `ObjectFilter.*` is WIRED to the real `mercs2_core` filter registry + object label store: the
    /// label boolean-expression predicate evaluates against real labels, and the include/exclude sets
    /// work — all driven through Lua.
    #[test]
    fn game_lua_object_filter_evaluates_real_predicate() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // Label two objects, then filter for "China&&Vehicle".
        sh.exec(
            r#"
            Object.AddLabel(__guid(100), "China"); Object.AddLabel(__guid(100), "Vehicle")
            Object.AddLabel(__guid(200), "China")
            uFilter = ObjectFilter.Create()
            ObjectFilter.SetFilter(uFilter, "China&&Vehicle")
        "#,
            "@of",
        )
        .unwrap();

        // 100 (China+Vehicle) matches; 200 (China only) does not — real predicate evaluation.
        let m100: bool = sh.eval("return ObjectFilter.Eval(uFilter, __guid(100))").unwrap();
        let m200: bool = sh.eval("return ObjectFilter.Eval(uFilter, __guid(200))").unwrap();
        assert!(m100, "China&&Vehicle matches the labelled vehicle");
        assert!(!m200, "China-only object fails China&&Vehicle");

        // Explicit include overrides a failing predicate. Arg 3 is **bExclude**, so `false` includes
        // (retail polarity — see `ObjectFilter::add`; this test asserted the inverse until 2026-07-26).
        sh.exec("ObjectFilter.AddObject(uFilter, __guid(200), false)", "@of").unwrap();
        let m200b: bool = sh.eval("return ObjectFilter.Eval(uFilter, __guid(200))").unwrap();
        assert!(m200b, "explicit include forces a match");
        let objs: Vec<mercs2_script::Guid> =
            sh.eval("return ObjectFilter.GetObjects(uFilter, false)").unwrap();
        let objs: Vec<i64> = objs.into_iter().map(|g| g.raw() as i64).collect();
        assert_eq!(objs, vec![200]);

        // And the other way: `true` excludes, beating a passing predicate.
        sh.exec("ObjectFilter.AddObject(uFilter, __guid(100), true)", "@of").unwrap();
        let m100b: bool = sh.eval("return ObjectFilter.Eval(uFilter, __guid(100))").unwrap();
        assert!(!m100b, "bExclude=true must exclude even when the predicate passes");
    }

    /// `Object.Attach`/`Detach` drive a REAL attachment graph the getters read (were no-op stubs +
    /// default getters — the parent never changed).
    #[test]
    fn game_lua_object_attach_graph() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // Retail argument order (0x5D1060): (parent, hardpoint, child) — as shipped `mrxactionhijack.lua:414`
        // calls it — and the 2-argument form without a hardpoint. It answers true and the attached guid.
        let (ok, g): (bool, mercs2_script::Guid) = sh.eval(r#"return Object.Attach(__guid(10), "hp_gun", __guid(500))"#).unwrap();
        assert!(ok);
        assert_eq!(g.raw(), 500);
        sh.exec("Object.Attach(__guid(10), __guid(501))", "@a").unwrap();
        let hp = host.borrow().physical_links().borrow().record(10, 500).unwrap().hardpoint;
        assert_eq!(hp, pandemic_hash_m2("hp_gun"), "the hardpoint is the hash of its name (0x59FB00 → 0x824270)");
        assert_eq!(host.borrow().physical_links().borrow().record(10, 501).unwrap().hardpoint, 0);

        // IsAttached (0x5D13C0) takes the pair, either way round.
        assert!(sh.eval::<bool>("return Object.IsAttached(__guid(10), __guid(500))").unwrap());
        assert!(sh.eval::<bool>("return Object.IsAttached(__guid(500), __guid(10))").unwrap());
        assert!(!sh.eval::<bool>("return Object.IsAttached(__guid(500), __guid(501))").unwrap());
        assert!(!sh.eval::<bool>("return Object.IsAttached(__guid(500))").unwrap());
        let mut kids: Vec<mercs2_script::Guid> =
            sh.eval("return Object.GetAttachedObjects(__guid(10))").unwrap();
        kids.sort();
        assert_eq!(kids.iter().map(|g| g.raw()).collect::<Vec<_>>(), vec![500, 501], "both children");

        // Detach (0x5D1280) is (parent, child), as shipped `barbell.lua:2` and the hijack scripts call it:
        // a parent that is not the owner answers nil and leaves the row; no child answers false.
        assert!(sh.eval::<Option<bool>>("return Object.Detach(__guid(11), __guid(500))").unwrap().is_none());
        assert_eq!(sh.eval::<Option<bool>>("return Object.Detach(__guid(10))").unwrap(), Some(false));
        assert!(host.borrow().object_is_attached(10, 500));
        assert_eq!(sh.eval::<Option<bool>>("return Object.Detach(__guid(10), __guid(500))").unwrap(), Some(true));
        assert!(!host.borrow().object_is_attached(10, 500));
        assert_eq!(host.borrow().object_attached_objects(10), vec![501]);
    }

    /// `Object.Attach` runs the RuntimePhysicalLink add listeners (`0x4FD4C0`, `0x5182C0`): a bare host,
    /// with no streaming world, can answer them only for keys without a SceneObject row, and errs by name
    /// otherwise, leaving the relation as it was.
    #[test]
    fn object_attach_of_a_key_with_a_scene_row_needs_the_streaming_world() {
        let mut host = GameScriptHost::new("vz");
        host.guids().borrow_mut().set_scene(500, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0x8000_4385, state: 0 });
        let err = host.object_attach(10, 0, 500).expect_err("listeners with a row and no stream");
        assert!(err.contains("0x4FD4C0") && err.contains("streaming world"), "{err}");
        assert!(host.object_attached_objects(10).is_empty(), "nothing inserted");
        assert_eq!(host.object_attach(10, 0, 501), Ok(Some(501)), "no row: the listeners do nothing");
    }

    /// `Object.GetParent` (0x5CBC50 → 0x6654B0) reads the SceneObject row's `+0x14`: the template the
    /// object was placed or spawned from (shipped `mrxplayer.lua:639` names it `uCharacterTemplate`), not an
    /// attachment parent.
    #[test]
    fn game_lua_object_get_parent_is_the_template() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        // Attached before its row exists: with a SceneObject row the add listeners need a streaming world,
        // which this bare host has none of.
        sh.exec(r#"Object.Attach(__guid(10), "hp_gun", __guid(500))"#, "@a").unwrap();
        host.borrow().guids().borrow_mut().set_scene(500, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0x8000_4385, state: 2 });
        let parent: mercs2_script::Guid = sh.eval("return Object.GetParent(__guid(500))").unwrap();
        assert_eq!(parent.raw(), 0x8000_4385);
        let kind: String = sh.eval("return type(Object.GetParent(__guid(500)))").unwrap();
        assert_eq!(kind, "userdata");
        assert!(sh.eval::<Option<mercs2_script::Guid>>("return Object.GetParent(__guid(10))").unwrap().is_none(), "no row → nil");
    }

    /// `VO.*` drives the real `crate::audio::VoManager`: a cue plays a line (active), Cancel stops it,
    /// SetCinematicMode toggles the real flag — all through Lua (were no-op stubs).
    #[test]
    fn game_lua_vo_drives_real_vo_manager() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // Cue a line → the VoManager has an active line. `VO.Cue` returns the engine's verdict as a
        // boolean (`FUN_004B86E0`: the shim pushes a Lua boolean).
        let accepted: bool = sh.eval(r#"return VO.Cue(1, "vo_intro_001")"#).unwrap();
        assert!(accepted, "VO.Cue accepts the line (an empty VoManager takes any priority)");
        assert!(host.borrow().audio.borrow().vo_is_active(), "VoManager has an active line");

        // Cancel by the same cue name stops it.
        sh.exec(r#"VO.Cancel(1, "vo_intro_001")"#, "@vo").unwrap();
        assert!(!host.borrow().audio.borrow().vo_is_active(), "Cancel stopped the active VO line");

        // Cinematic mode toggles the real flag.
        sh.exec("VO.SetCinematicMode(true)", "@vo").unwrap();
        assert!(host.borrow().audio.borrow().vo_cinematic_mode());
    }

    /// `_GuiInternal.*` drives the REAL `crate::widgets::WidgetTree`: create widgets, set/get their state, parent
    /// them, and text/image data round-trips — all through Lua (was a no-op HUD).
    #[test]
    fn game_lua_hud_drives_real_widget_tree() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        host.borrow_mut().set_display([1600, 900]).unwrap();
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // Create a text widget, set its text + visibility → read them back.
        sh.exec(
            r#"
            wRoot = _GuiInternal.CreateWidget()
            wText = _GuiInternal.CreateTextWidget()
            _GuiInternal.SetTextText(wText, "OBJECTIVE COMPLETE")
            _GuiInternal.SetTextScale(wText, 2.0)
            _GuiInternal.SetWidgetVisible(wText, false)
            _GuiInternal.SetWidgetLocation(wText, 100, 200, 340, 264)
            _GuiInternal.AddWidgetChild(wRoot, wText)
        "#,
            "@hud",
        )
        .unwrap();

        let text: String = sh.eval("return _GuiInternal.GetTextText(wText)").unwrap();
        assert_eq!(text, "OBJECTIVE COMPLETE");
        let scale: f32 = sh.eval("return _GuiInternal.GetTextScale(wText)").unwrap();
        assert_eq!(scale, 2.0);
        let vis: bool = sh.eval("return _GuiInternal.GetWidgetVisible(wText)").unwrap();
        assert!(!vis, "SetWidgetVisible(false) persisted");
        // A widget location is a rect: four in, four out (`mrxguibase.lua` `Widget:GetLocation`
        // destructures `nX1, nY1, nX2, nY2`).
        let loc: (f32, f32, f32, f32) = sh.eval("return _GuiInternal.GetWidgetLocation(wText)").unwrap();
        assert_eq!(loc, (100.0, 200.0, 340.0, 264.0));

        // The tree really parented the text under the root.
        let wtext: i64 = sh.eval("return wText").unwrap();
        let kids: Vec<i64> = sh.eval("return _GuiInternal.GetWidgetChildren(wRoot)").unwrap();
        assert_eq!(kids, vec![wtext]);
        assert_eq!(host.borrow().hud.len(), 2, "two widgets live in the tree");

        // Gui markers drive the real MarkerSet.
        sh.exec(
            r#"
            mObj = Gui.AddObjective()
            Gui._MarkerSetLocation(mObj, 300, 5, 400)
            Gui._MarkerSetFollowGuid(mObj, __guid(0x1234))
            Gui._MarkerPulse(mObj)
        "#,
            "@mk",
        )
        .unwrap();
        let mid: u64 = sh.eval::<i64>("return mObj").unwrap() as u64;
        let mk = host.borrow();
        let marker = mk.markers.get(mid).unwrap();
        assert_eq!(marker.location, [300.0, 5.0, 400.0]);
        assert_eq!(marker.follow_guid, 0x1234);
        assert!(marker.pulsing);
    }

    /// `SetWidgetLocation` as `FUN_005B4FA0` sets it: a coordinate that is not a number keeps its value,
    /// and `x1, y1` alone moves the widget whole, keeping its size.
    #[test]
    fn set_widget_location_keeps_what_it_is_not_given() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        host.borrow_mut().set_display([1600, 900]).unwrap();
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        let at = |lua: &str| -> (f32, f32, f32, f32) {
            sh.exec(lua, "@loc").unwrap();
            sh.eval("return _GuiInternal.GetWidgetLocation(w)").unwrap()
        };
        assert_eq!(at("w = _GuiInternal.CreateImageWidget() _GuiInternal.SetWidgetLocation(w, 10, 20, 110, 70)"), (10.0, 20.0, 110.0, 70.0));
        // `MrxGuiHudFactionGauge`'s `SetLocation(nX2, nil, nX2, nil)`: the y edges stay.
        assert_eq!(at("_GuiInternal.SetWidgetLocation(w, 90, nil, 90, nil, true)"), (90.0, 20.0, 90.0, 70.0));
        // Two numbers move the rect, far corner with it (vtbl `+0x14`).
        assert_eq!(at("_GuiInternal.SetWidgetLocation(w, 100, 200, 340, 264)"), (100.0, 200.0, 340.0, 264.0));
        assert_eq!(at("_GuiInternal.SetWidgetLocation(w, 128, 68)"), (128.0, 68.0, 368.0, 132.0));
        // A numeric string is a number to `lua_isnumber`.
        assert_eq!(at("_GuiInternal.SetWidgetLocation(w, '0', '0', nil, 1)"), (0.0, 0.0, 368.0, 1.0));
    }

    /// Retail registers `Atmosphere`, `Bloom`, `Contrast` and `Monochrome` only as children of the
    /// `Graphics` table (marker rows inside the `luaL_Reg` at `0x00B9A4D0`), never as globals. The
    /// shipped `SetDefaultAtmosphere` (`mrxbootstrap.lua`, run for every level but vz) calls all
    /// four through `Graphics`; it runs here as shipped and its calls land on the render state.
    #[test]
    fn set_default_atmosphere_runs_through_the_graphics_children() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();

        for global in ["Atmosphere", "Bloom", "Contrast", "Monochrome"] {
            let present: bool = sh.eval(&format!("return {global} ~= nil")).unwrap();
            assert!(!present, "{global} is not a global in retail");
        }

        let src = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../mercs2_script/corpus/mercs2-luacd/src/resident/mrxbootstrap.lua"),
        )
        .expect("the shipped mrxbootstrap.lua");
        let start = src.find("function SetDefaultAtmosphere()").expect("SetDefaultAtmosphere");
        let end = start + src[start..].find("\nfunction ").expect("a function after SetDefaultAtmosphere");
        sh.exec(&format!("{}\nSetDefaultAtmosphere()", &src[start..end]), "@setdefaultatmosphere").unwrap();

        let h = host.borrow();
        let bloom = &h.render.bloom;
        assert_eq!((bloom.blur_radius, bloom.threshold, bloom.multiplier), (0.5, 0.775, 0.0));
        assert_eq!((bloom.contrast_limit, bloom.contrast_multiplier), (0.1, 1.5));
        // `End(8)` starts a blend of 8 s, but every setter of this batch is a typed one, and those are dropped inside a
        // batch: the look stays what it was (recorded in the original, scene `sky/l3_shipped_default`).
        let regions = h.atmosphere_regions();
        let mut m = regions.borrow_mut();
        assert!(m.is_interpolating(), "End(8) starts the blend");
        let look = |m: &crate::atmosphere_regions::AtmosphereRegions| (m.live().time, m.live().scatter.inscattering, m.live().scatter.extinction, m.live().ambient_color);
        let before = look(&m);
        m.tick([0.0, 0.0], 8.0);
        m.tick([0.0, 0.0], 0.0);
        assert!(!m.is_interpolating());
        assert_eq!(look(&m), before);

        // Gradients (0,128: black to 0,.65,.35,0) then (128,255: that to white), as bytes.
        let t = &h.render.monochrome.0;
        let entry = |i: usize| [t[4 * i], t[4 * i + 1], t[4 * i + 2], t[4 * i + 3]];
        assert_eq!(entry(0), [0, 0, 0, 0]);
        assert_eq!(entry(128), [0, 165, 89, 0], "the second gradient starts at entry 128 and overwrites it");
        assert!((254..=255).contains(&entry(255)[0]), "the ramp ends at white: {:?}", entry(255));
        assert!((1..256).all(|i| entry(i)[1] >= entry(i - 1)[1] || i == 128), "the green ramp rises");
    }

    /// The exe's setters read their numbers with `lua_isnumber`: a missing or non-number argument
    /// stores nothing and returns one nil (`0x005B2368`, `0x005B23CA`, `0x005B2478`, `0x005B2B48`); a
    /// numeric string is a number.
    #[test]
    fn bad_setter_arguments_return_nil_and_change_nothing() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        let counts: bool = sh
            .eval(
                r#"return select('#', Graphics.Bloom.SetThreshold("x")) == 1
                  and select('#', Graphics.Bloom.SetThreshold()) == 1
                  and select('#', Graphics.Contrast.SetLimit({})) == 1
                  and select('#', Graphics.Monochrome.SetGradient(0, 128, 0, 0, 0, 0, 0, 0.65, 0.35)) == 1
                  and select('#', Graphics.SetBoundaryEffect(nil)) == 1
                  and select('#', Graphics.Bloom.SetThreshold(0.5)) == 0"#,
            )
            .unwrap();
        assert!(counts);
        let h = host.borrow();
        assert_eq!(h.render.bloom.threshold, 0.5, "only the numeric call stored");
        assert_eq!(h.render.bloom.contrast_limit, 0.0);
        assert_eq!(h.render.monochrome.0, [0u8; 1024]);
        drop(h);
        sh.exec(r#"Graphics.Contrast.SetLimit("0.25")"#, "@str").unwrap();
        assert_eq!(host.borrow().render.bloom.contrast_limit, 0.25, "a numeric string is a number");
    }

    /// The presentation namespaces drive the real `mercs2_core::RenderSettings`: the atmosphere generic
    /// value/color store + bloom/graphics/fade params round-trip through Lua (were no-op stubs).
    #[test]
    fn game_lua_render_state_roundtrip() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // Atmosphere keyed values land in a batch's staging buffer and reach the look at `End`; the
        // typed setters outside a batch write the live look.
        sh.exec(r#"Graphics.Atmosphere.Begin(); Graphics.Atmosphere.SetValue("fBloomAmount", 0.35); Graphics.Atmosphere.End(0)"#, "@atm").unwrap();
        let regions = host.borrow().atmosphere_regions();
        regions.borrow_mut().tick([0.0, 0.0], 0.0);
        let v: f32 = sh.eval(r#"return Graphics.Atmosphere.GetValue("fBloomAmount")"#).unwrap();
        assert_eq!(v, 0.35);
        sh.exec("Graphics.Atmosphere.SetLightIntensity(2.5)", "@atm2").unwrap();
        assert_eq!(regions.borrow().live().light_intensity, 2.5);

        // Bloom + graphics + fade land on the state.
        sh.exec("Graphics.Bloom.SetThreshold(0.8); Graphics.SetGamma(0, 0.8, 1.2); Fade.CameraFade(0,0,0,1)", "@fx").unwrap();
        assert_eq!(host.borrow().render.bloom.threshold, 0.8);
        // `0x005B03B0` reads three numbers and stores nothing: the resting 1.0 stays.
        assert_eq!(host.borrow().render.graphics.gamma, 1.0);
        assert_eq!(host.borrow().render.fade.camera_fade, [0.0, 0.0, 0.0, 1.0]);
        // Graphics shadow distance Set↔Get round-trips.
        let sd: f32 = sh.eval("Graphics.SetShadowBaseDistance(250); return Graphics.GetShadowBaseDistance()").unwrap();
        assert_eq!(sd, 250.0);

        // CameraFx cinematic controller: each call names its camera first; yaw arrives in degrees, held in radians
        // (`0x005AEF78`: times the word at `0x00DF5B54`, pi/180).
        sh.exec("Camera.SetYaw(__guid(1), 180)", "@yaw").unwrap();
        assert_eq!(host.borrow().camera_fx.yaw, std::f32::consts::PI);
        host.borrow().guids().borrow_mut().set_scene(0x77, mercs2_core::SceneRow { pos: [4.0, 5.0, 6.0], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
        // `Camera.Shake(uCamera, sShake, uTarget, nAmp, nTime)` — the single-float form never existed.
        sh.exec(
            "Camera.SetPosition(__guid(1),1,2,3); Camera.Follow(__guid(1), __guid(0x77)); Camera.Shake(__guid(0), \"ShakeCameraMedium\", __guid(0x77), 0.5, 0)",
            "@cam",
        )
        .unwrap();
        assert_eq!(host.borrow().camera_fx.position, [1.0, 2.0, 3.0]);
        assert_eq!(host.borrow().camera_fx.follow_guid, 0x77);
        let posts = host.borrow_mut().take_camera_posts();
        assert_eq!(posts.len(), 1);
        assert_eq!((posts[0].record.id, posts[0].record.value, posts[0].f2, posts[0].key), (crate::camera_shake::id::MEDIUM, 0.5, 0.0, 0));
        assert_eq!(posts[0].pos, [4.0, 5.0, 6.0]);
        // A target without a transform record posts nothing and the command returns false (`0x5AF3E5`).
        let posted: bool = sh.eval("return Camera.Shake(__guid(0), \"ShakeCameraMedium\", __guid(0x78), 0.5, 0)").unwrap();
        assert!(!posted);
        assert!(host.borrow_mut().take_camera_posts().is_empty());
        let posted: bool = sh.eval("return Camera.Shake(__guid(0), \"ShakeCameraMedium\", __guid(0x77), 0.5, 0)").unwrap();
        assert!(posted);
    }

    /// `Human.Inventory.*` drives a REAL per-character weapon loadout: set/get/equip/drop round-trips through
    /// Lua (was empty getters + no-op mutators).
    #[test]
    fn game_lua_inventory_loadout() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // The loadout is real ECS state now, so this needs a live world with entities that carry
        // `RuntimeInventory` (the human) and `Equipment` (the weapons). The previous version of this
        // test passed bare integers against a flat `HashMap<u64, Vec<u64>>` shadow table on the host —
        // a model `inventory_equipment_code_map.md` §10 rejects outright.
        let world = Rc::new(RefCell::new(World::new()));
        let (ch, rifle, carbine, pistol) = {
            let mut w = world.borrow_mut();
            use mercs2_combat::components::{Equipment, EquipmentType, RuntimeInventory};
            let ch = w.spawn((RuntimeInventory::default(), mercs2_core::HumanState::default()));
            let row = |class| Equipment { class, equipment_class: 0, equipment_name: 0, local_hardpoint: 0, remote_hardpoint: 0 };
            let rifle = w.spawn((row(EquipmentType::Primary),));
            let carbine = w.spawn((row(EquipmentType::Primary),));
            let pistol = w.spawn((row(EquipmentType::Secondary),));
            for (e, guid) in [(ch, 0x1000u64), (rifle, 0x10), (carbine, 0x20), (pistol, 0x30)] {
                host.borrow().bind_entity(guid, e);
            }
            (ch, rifle, carbine, pistol)
        };
        // FUN_006F8EF0 applies only with the character's transform (0x6F8F1F): its SceneObject row.
        host.borrow().guids.borrow_mut().set_scene(0x1000, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
        host.borrow_mut().attach_world(world.clone());

        // `SetAllWeapons` returns a BOOLEAN (it pushed nothing before): FUN_006F8EF0's, which is
        // FUN_005283F0's — true for an empty loadout, false for a locked character (0x52840F).
        let ok: bool = sh.eval("return Human.Inventory.SetAllWeapons(__guid(0x1000), {})").unwrap();
        assert!(ok, "SetAllWeapons pushes a boolean");
        world.borrow().get::<&mut mercs2_combat::components::RuntimeInventory>(ch).unwrap().flags.set_locked(true);
        let ok: bool = sh.eval("return Human.Inventory.SetAllWeapons(__guid(0x1000), {})").unwrap();
        assert!(!ok, "a locked character's loadout is refused");
        world.borrow().get::<&mut mercs2_combat::components::RuntimeInventory>(ch).unwrap().flags.set_locked(false);

        // The loadout `SetAllWeapons(ch, {carbine, rifle, pistol})` leaves (FUN_005283F0 then FUN_00527E70):
        // the carbine equipped in `+0x00`, the rifle in `+0x0C`, the pistol equipped in `+0x04`. Its give and
        // attach calls are not ported (`set_all_weapons_with_an_instance_posts_the_give_and_stops_at_the_owner`), so the
        // edges and slots are written here.
        {
            use mercs2_combat::components::{CarriedBy, RuntimeInventory};
            let mut w = world.borrow_mut();
            for (seq, (e, flags)) in [(carbine, 1), (rifle, 0), (pistol, 1)].into_iter().enumerate() {
                w.insert_one(e, CarriedBy { holder: ch, flags, seq: seq as u32, hardpoint: 0 }).unwrap();
            }
            let mut inv = w.get::<&mut RuntimeInventory>(ch).unwrap();
            inv.equipped_primary = Some(carbine);
            inv.last_primary = Some(rifle);
            inv.equipped_secondary = Some(pistol);
        }

        // `GetAllWeapons` returns ONE array table — primaries (equipped first) then secondaries.
        // Asserted through Lua so the assertion sees exactly what a script sees.
        let (n, last): (i64, mercs2_script::Guid) = sh
            .eval(
                "local t = Human.Inventory.GetAllWeapons(__guid(0x1000)) \
                 return #t, t[#t]",
            )
            .unwrap();
        assert_eq!(n, 3, "one flat list of all three weapons");
        assert_eq!(last.raw(), 0x30, "the secondary sorts after the primaries");

        // And the handles it hands back are lightuserdata, so a script's own `type(w) == "userdata"`
        // gate passes on them.
        let kind: String =
            sh.eval("return type(Human.Inventory.GetAllWeapons(__guid(0x1000))[1])").unwrap();
        assert_eq!(kind, "userdata", "handles cross the boundary as lightuserdata");

        // Primary and secondary are occupied SIMULTANEOUSLY — the single-index model made these two
        // getters mutually exclusive.
        let p: mercs2_script::Guid = sh.eval("return Human.Inventory.GetPrimaryWeapon(__guid(0x1000))").unwrap();
        let s: mercs2_script::Guid = sh.eval("return Human.Inventory.GetSecondaryWeapon(__guid(0x1000))").unwrap();
        assert!(p.is_some() && s.raw() == 0x30, "both slots live at once: {p:?} / {s:?}");

        // `DropWeapon` returns a boolean.
        let dropped: bool = sh.eval("return Human.Inventory.DropWeapon(__guid(0x1000), __guid(0x20))").unwrap();
        assert!(dropped);
        // Not because `Drop` promotes — because `GetPrimaryWeapon` falls back to `+0x0C` (§4.6/§8.3).
        let p: mercs2_script::Guid = sh.eval("return Human.Inventory.GetPrimaryWeapon(__guid(0x1000))").unwrap();
        assert_eq!(p.raw(), 0x10, "the getter falls back to the other primary");

        // `ReloadAll` REQUIRES its second argument — nil without it, per retail's bail.
        let bare: Option<bool> = sh.eval("return Human.Inventory.ReloadAll(__guid(0x1000))").unwrap();
        assert_eq!(bare, None, "no arg 2 -> nil");
        let with: Option<bool> = sh.eval("return Human.Inventory.ReloadAll(__guid(0x1000), false)").unwrap();
        assert_eq!(with, Some(true));

        // An unresolvable handle reads nil and does not raise.
        let none: Option<i64> = sh.eval("return Human.Inventory.GetPrimaryWeapon(__guid(0x9999))").unwrap();
        assert_eq!(none, None);
    }

    /// A weapon instance handed to `SetAllWeapons` reaches FUN_00527450's weapon event (`0x527496`): the
    /// record `{weapon key, 0x8602E37D, 0, character key}` goes into the queue `0x01271990` with the port's
    /// subscribed set (none) as its mask; then the owner `FUN_0051FEE0`: a weapon without a RuntimeWeapon
    /// keeps the character as its pending owner (RuntimeOwnerGuid), one with a RuntimeWeapon takes the
    /// character and, for the possessed hero, the roster player that possesses it (the Players relation);
    /// and the give stops at the physics notify `FUN_00432740` (`0x5274A5`): this bare host has no streaming
    /// world, which holds the PhysicsActor rows (the notify with one attached: `npc_actors_retail`).
    #[test]
    fn set_all_weapons_with_an_instance_posts_the_give_and_stops_at_the_physics_notify() {
        use mercs2_combat::components::{Equipment, EquipmentType, RuntimeInventory, RuntimeOwnerGuid, RuntimeWeapon};
        let give = |character: u64, row: bool| {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let world = Rc::new(RefCell::new(World::new()));
            let character = if character == 0 { host.borrow().hero } else { character };
            let rifle = {
                let mut w = world.borrow_mut();
                let ch = w.spawn((RuntimeInventory::default(),));
                let rifle = w.spawn((Equipment { class: EquipmentType::Primary, equipment_class: 0, equipment_name: 0, local_hardpoint: 0, remote_hardpoint: 0 },));
                if row {
                    w.insert_one(rifle, mercs2_combat::inventory::WeaponListener::Thrown.record()).unwrap();
                }
                host.borrow().bind_entity(character, ch);
                host.borrow().bind_entity(0x10, rifle);
                // FUN_006F8EF0 applies only with the character's transform (0x6F8F1F): its SceneObject row.
                let key = u32::try_from(character).expect("32-bit key");
                host.borrow().guids.borrow_mut().set_scene(key, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
                rifle
            };
            host.borrow_mut().attach_world(world.clone());
            let stop = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                host.borrow_mut().inventory_set_weapons(character, vec![0x10]);
            }))
            .expect_err("the give stops at the physics notify");
            let msg = stop.downcast_ref::<String>().cloned().unwrap_or_default();
            assert!(msg.contains("FUN_00432740") && msg.contains("none is attached"), "{msg}");
            let h = host.borrow();
            assert_eq!(h.weapon_events.subscribed(), 0b11, "the sound translator and the minds");
            assert_eq!(h.weapon_events.records(), &[([0x10, mercs2_combat::inventory::EVENT_GIVEN, 0, character as u32], 0b11)]);
            assert_eq!(h.weapon_events.pending()[0], 1);
            let player = h.player.borrow().roster.iter().find(|p| p.character == character).map_or(0, |p| p.guid as u32);
            let w = world.borrow();
            let row = w.get::<&RuntimeWeapon>(rifle).ok().map(|r| *r);
            let pending = w.get::<&RuntimeOwnerGuid>(rifle).ok().map(|o| *o);
            (character as u32, player, row, pending)
        };
        let (ch, player, row, pending) = give(0x1000, false);
        assert_eq!((player, row, pending), (0, None, Some(RuntimeOwnerGuid(ch))));
        let (ch, player, row, pending) = give(0, true);
        assert_ne!(player, 0, "the hero is possessed by the roster's slot-0 player");
        assert_eq!(row, Some(RuntimeWeapon { owner: ch, player, ..mercs2_combat::inventory::WeaponListener::Thrown.record() }));
        assert_eq!(pending, None);
    }

    /// `Human.Inventory.SetAllWeapons` while the holder's weapon in use is a gun with the trigger held: the dismount
    /// `FUN_0051DFA0(gun, [0xDFDB5C] = -1.0, 0)` at `0x5BF374` is TriggerRelease over the gun's RuntimeWeapon row
    /// (`flags & 3 == 0`, the held bit `0x10`) and the owner's RuntimeInventory. Non-latched (state 0): the weapon in use
    /// goes (`0x0051E0AB`-side store), the trigger-released event `{gun, 0x603E7B14, 0, holder}` is posted, the held bit
    /// clears, and the binding goes on: with no weapons the apply does not run and the binding answers false. Latched
    /// (state bit 4, `flags & 0x0C` not `0x0C`): state bit 8 is set and the weapon in use stays. Before this port the
    /// binding stopped the game with "the dismount ... at 0x5BF374 is not ported" (the control fails on that code).
    #[test]
    fn set_all_weapons_releases_the_trigger_of_the_weapon_in_use() {
        use mercs2_combat::components::{RuntimeInventory, RuntimeWeapon};
        const HOLDER: u32 = 0x4000_0020;
        const GUN: u32 = 0x4000_0021;
        const EVENT_TRIGGER_RELEASED: u32 = 0x603E_7B14;
        let run = |latched: bool| {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let world = Rc::new(RefCell::new(World::new()));
            let (holder, gun) = {
                let mut w = world.borrow_mut();
                let gun = w.spawn((RuntimeWeapon { owner: HOLDER, flags: 0x10, state: if latched { 4 } else { 0 }, ..Default::default() },));
                let holder = w.spawn((RuntimeInventory { weapon_in_use: Some(gun), ..Default::default() },));
                (holder, gun)
            };
            host.borrow().bind_entity(u64::from(HOLDER), holder);
            host.borrow().bind_entity(u64::from(GUN), gun);
            host.borrow_mut().attach_world(world.clone());
            let applied = host.borrow_mut().inventory_set_weapons(u64::from(HOLDER), Vec::new());
            assert!(!applied, "no weapons: the apply is not run");
            let w = world.borrow();
            let rw = w.get::<&RuntimeWeapon>(gun).map(|r| *r).expect("the gun's row");
            let in_use = w.get::<&RuntimeInventory>(holder).map(|i| i.weapon_in_use.is_some()).expect("the holder's record");
            let h = host.borrow();
            let posted = h.weapon_events.records().iter().any(|(r, _)| r[0] == GUN && r[1] == EVENT_TRIGGER_RELEASED && r[3] == HOLDER);
            (rw.flags, rw.state, in_use, posted)
        };
        assert_eq!(run(false), (0, 0, false, true), "the release: the held bit clears, the weapon in use goes, the event posts");
        assert_eq!(run(true), (0, 12, true, true), "latched: state bit 8 set (4 | 8), the weapon in use stays, the event posts");
    }

    /// Weapon ammo, Fire burning state, and Object health/SendDamage are REAL host state driven through
    /// Lua (were no-op stubs / empty getters).
    #[test]
    fn game_lua_weapon_fire_damage() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // Weapon ammo: set clip + reserve, then Reload pulls from reserve into the clip.
        let w: i64 = 0x555;
        sh.exec(&format!("Weapon.SetClipAmmo(__guid({w}), 5); Weapon.SetReserveAmmo(__guid({w}), 90)"), "@wp").unwrap();
        assert_eq!(sh.eval::<i64>(&format!("return Weapon.GetClipAmmo(__guid({w}))")).unwrap(), 5);
        // Reload without argument 2 is the exe's bail: nothing asked, nothing changes.
        sh.exec(&format!("Weapon.Reload(__guid({w}))"), "@wp").unwrap();
        assert!(host.borrow_mut().take_weapon_reloads().is_empty());
        assert_eq!(sh.eval::<i64>(&format!("return Weapon.GetClipAmmo(__guid({w}))")).unwrap(), 5);
        // With argument 2 above 0 the reload body is asked for (the game runs it over the weapon's rows).
        sh.exec(&format!("Weapon.Reload(__guid({w}), true)"), "@wp").unwrap();
        assert_eq!(host.borrow_mut().take_weapon_reloads(), [w as u32]);

        // Fire: Ignite sets burning, Extinguish clears it.
        sh.exec("Graphics.FuelTrail.Ignite(__guid(0x700))", "@fr").unwrap();
        assert!(host.borrow().object_is_burning(0x700));
        sh.exec("Graphics.FuelTrail.Extinguish(__guid(0x700))", "@fr").unwrap();
        assert!(!host.borrow().object_is_burning(0x700));

        // `0x5D2BE0`: SendDamage reads (guid, node hash, damage); a number where the node hash goes is a bad read, which
        // answers nil and leaves the health alone; with the three good reads the exe damages a node, not the object.
        let bad: Option<bool> = sh.eval("return ObjectState.SendDamage(__guid(0x800), 40, 1)").unwrap();
        assert_eq!(bad, None);
        assert_eq!(host.borrow().object_health(0x800), None, "a key with no health answers nil and gets none made");
        sh.exec("ObjectState.SendDamage(__guid(0x800), String.GetHash('Slice00'), 100)", "@sd").unwrap();
        assert_eq!(host.borrow().object_health(0x800), None, "the damage makes no health for a key with none");
    }

    /// `Pg` regions/alarms + `Airstrike` designators/ordnance drive real host state through Lua.
    #[test]
    fn game_lua_pg_regions_and_airstrike() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // Region registry: CreateRegion mints a stable handle; re-creating the name reuses it.
        let r1: mercs2_script::Guid =
            sh.eval(r#"return Junk.CreateRegion("bank_lobby", 10, 0, 20, 5)"#).unwrap();
        let r2: mercs2_script::Guid =
            sh.eval(r#"return Junk.CreateRegion("bank_lobby", 11, 0, 21, 6)"#).unwrap();
        let (r1, r2) = (r1.raw() as i64, r2.raw() as i64);
        assert_eq!(r1, r2, "same-named region reuses its handle");
        assert_eq!(host.borrow().regions.get(&(r1 as u64)).copied(), Some(([11.0, 0.0, 21.0], 6.0)));

        // Alarm state: Activate then Toggle.
        sh.exec("Junk.ActivateAlarm(__guid(0x42), true)", "@al").unwrap();
        assert!(!host.borrow().pg_alarm_active(0x42), "the post only queues; the reader sets the state");
        let uses = host.borrow_mut().take_alarm_uses();
        assert_eq!(uses, vec![(0x42, None, true)]);
        assert!(host.borrow().pg_alarm_active(0x42));
        let n: i64 = sh.eval("return select('#', Junk.ToggleAlarm(__guid(0x42)))").unwrap();
        assert_eq!(n, 0, "the exe returns no values");
        let uses = host.borrow_mut().take_alarm_uses();
        assert_eq!(uses, vec![(0x42, None, false)], "toggle turns the active alarm off");

        // Airstrike designator lifecycle + FindDesignatorOwner.
        sh.exec("Airstrike.EquipDesignator(__guid(0x2))", "@as").unwrap();
        let owner: mercs2_script::Guid = sh.eval("return Airstrike.FindDesignatorOwner()").unwrap();
        let owner = owner.is_some().then(|| owner.raw() as i64);
        assert_eq!(owner, Some(2));
        // Ordnance spawn is recorded (kind + position).
        sh.exec("Airstrike.SpawnOrdnance(100, 5, 200)", "@as").unwrap();
        assert_eq!(host.borrow().airstrikes.last().unwrap(), &("ordnance".to_string(), [100.0, 5.0, 200.0]));
    }

    /// `Human.*` weapon/ragdoll/grapple flag verbs drive the real per-human flag store through Lua.
    #[test]
    fn game_lua_human_flags() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        let g: i64 = 0x1000;
        use mercs2_combat::components::{InventoryFlags, RuntimeInventory};
        let world = Rc::new(RefCell::new(World::new()));
        let ch = world.borrow_mut().spawn((RuntimeInventory::default(), mercs2_core::HumanState::default()));
        host.borrow().bind_entity(g as u64, ch);
        host.borrow_mut().attach_world(world.clone());
        let flags = || world.borrow().get::<&RuntimeInventory>(ch).unwrap().flags.0;
        assert!(host.borrow().human_weapons_enabled(g as u64), "weapons enabled by default");
        sh.exec(&format!("Human.DisableWeapons(__guid({g}))"), "@hu").unwrap();
        assert!(flags() & InventoryFlags::LOCKED != 0, "DisableWeapons sets the inventory's lock the fire path reads");
        assert!(!host.borrow().human_weapons_enabled(g as u64));
        sh.exec(&format!("Human.EnableWeapons(__guid({g}))"), "@hu").unwrap();
        assert!(flags() & InventoryFlags::LOCKED == 0);
        assert!(host.borrow().human_weapons_enabled(g as u64));
        sh.exec(&format!("Human.SetFireLock(__guid({g}), true)"), "@hu").unwrap();
        assert!(flags() & InventoryFlags::FIRE_LOCKED != 0, "SetFireLock sets +0x2C & 0x10 (0x529D50)");
        sh.exec(&format!("Human.SetFireLock(__guid({g}), false)"), "@hu").unwrap();
        assert!(flags() & InventoryFlags::FIRE_LOCKED == 0);

        sh.exec(&format!("Human.Knockdown(__guid({g}), 0.5)"), "@hu").unwrap();
        assert!(host.borrow().human_is_knocked_down(g as u64), "Knockdown ragdolls the human");

        // StopGrappling clears the grapple flag; IsGrappling reads the real store.
        host.borrow_mut().human_flags.entry(g as u64).or_default().grappling = true;
        let grap: bool = sh.eval(&format!("return Human.IsGrappling(__guid({g}))")).unwrap();
        assert!(grap);
        sh.exec(&format!("Human.StopGrappling(__guid({g}))"), "@hu").unwrap();
        assert!(!host.borrow().human_is_grappling(g as u64));
    }

    /// `Human.Knockdown(guid, nDuration)` (`0x5BD860`) stores its second argument verbatim at RTHuman `+0x38` (`0x5BD8F5`).
    #[test]
    fn game_lua_knockdown_stores_the_duration_in_rthuman() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let world = Rc::new(RefCell::new(World::new()));
        let man = world.borrow_mut().spawn((mercs2_core::RtHuman::at_creation(None, false),));
        host.borrow().bind_entity(0x1000, man);
        host.borrow_mut().attach_world(world.clone());
        assert_eq!(world.borrow().get::<&mercs2_core::RtHuman>(man).unwrap().words_18[8], 0.0, "zero at creation");
        sh.exec("Human.Knockdown(__guid(0x1000), 0.5)", "@hu").unwrap();
        assert_eq!(world.borrow().get::<&mercs2_core::RtHuman>(man).unwrap().words_18[8], 0.5);
        sh.exec("Human.Knockdown(__guid(0x1000), 4.25)", "@hu").unwrap();
        assert_eq!(world.borrow().get::<&mercs2_core::RtHuman>(man).unwrap().words_18[8], 4.25);
        assert!(sh.exec("Human.Knockdown(__guid(0x1000))", "@hu").is_err(), "argument 2 is a required number");
    }

    /// `Net.*` session mode drives real NetState: SP defaults to offline server; ConnectToServer/
    /// StartServer/Stop transition it, and the getters read it.
    #[test]
    fn game_lua_net_session_mode() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // SP default: server, not active, not multiplayer.
        assert!(sh.eval::<bool>("return Net.IsServer()").unwrap());
        assert!(!sh.eval::<bool>("return Net.IsActive()").unwrap());
        assert!(!sh.eval::<bool>("return Net.IsClient()").unwrap());

        // ConnectToServer → client + active + host name.
        sh.exec(r#"Net.ConnectToServer("dedicated-01")"#, "@net").unwrap();
        assert!(sh.eval::<bool>("return Net.IsClient()").unwrap());
        assert!(!sh.eval::<bool>("return Net.IsServer()").unwrap());
        assert!(sh.eval::<bool>("return Net.IsActive()").unwrap());
        assert_eq!(sh.eval::<String>("return Net.GetHostName()").unwrap(), "dedicated-01");

        // Stop → back to the offline SP server.
        sh.exec("Net.Stop()", "@net").unwrap();
        assert!(sh.eval::<bool>("return Net.IsServer()").unwrap());
        assert!(!sh.eval::<bool>("return Net.IsActive()").unwrap());
    }

    /// `Object.GetNodeHealth` (`0x5CC120`) answers the node's `cur` from the object's RuntimeNodeHealth row (`u16` at `+6`,
    /// `0x5CC1FF`), 0.0 for a node the row lacks or an object without a row (`0x5CC1EA`), nil for an argument that is not a
    /// guid or a name (`0x5CC15C`, `0x5CC1A7`). `islandfortress.lua` `KillNode` sends its damage only when it is above 0.
    #[test]
    fn game_lua_get_node_health_answers_the_nodes_row() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let hash = mercs2_formats::hash::pandemic_hash_m2;
        let mut rows = std::collections::BTreeMap::new();
        rows.insert(0x10, vec![crate::combat::damage::PartHealth::new(hash("Slice2B"), 100.0, 1.0, 0.0), crate::combat::damage::PartHealth::new(hash("Slice2C"), 250.0, 1.0, 0.0)]);
        host.borrow_mut().set_node_health_rows(rows);
        // Each object holds a Health, as a live object does: `Object.SetHealth` writes only into a row that exists (`0x005CBEE0`),
        // so the test gives them one instead of relying on a write that makes none.
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        for key in [0x10u64, 0x12] {
            let e = world.borrow_mut().spawn((Transform::IDENTITY, mercs2_core::Health::new(100.0)));
            host.borrow().bind_entity(key, e);
        }
        assert_eq!(sh.eval::<f32>(r#"return Object.GetNodeHealth(__guid(0x12), "Slice2B")"#).unwrap(), 0.0, "a health record with no NodeHealth rows: an empty row");
        assert_eq!(sh.eval::<f32>(r#"return Object.GetNodeHealth(__guid(0x10), "Slice2B")"#).unwrap(), 100.0);
        assert_eq!(sh.eval::<f32>(r#"return Object.GetNodeHealth(__guid(0x10), "Slice2C")"#).unwrap(), 250.0);
        assert_eq!(sh.eval::<f32>(r#"return Object.GetNodeHealth(__guid(0x10), "Slice9")"#).unwrap(), 0.0, "a node the row lacks");
        assert_eq!(sh.eval::<f32>(r#"return Object.GetNodeHealth(__guid(0x11), "Slice2B")"#).unwrap(), 0.0, "an object without a row");
        assert!(sh.eval::<bool>(r#"return Object.GetNodeHealth(nil, "Slice2B") == nil"#).unwrap());
        assert!(sh.eval::<bool>(r#"return Object.GetNodeHealth(__guid(0x10)) == nil"#).unwrap());
    }

    /// `islandfortress.lua` `KillNode` (lines 69-71): a node with health above 0 leads to `SendDamage(guid, hash, 1)`, which
    /// reads the exe's shape `0x5D2BE0`, logs its unported node effect and does not touch the object's own health.
    #[test]
    fn game_lua_island_fortress_kill_node_reaches_send_damage_without_hurting_the_object() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let hash = mercs2_formats::hash::pandemic_hash_m2;
        let mut rows = std::collections::BTreeMap::new();
        rows.insert(0x10, vec![crate::combat::damage::PartHealth::new(hash("Slice2B"), 100.0, 1.0, 0.0)]);
        host.borrow_mut().set_node_health_rows(rows);
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let e = world.borrow_mut().spawn((Transform::IDENTITY, mercs2_core::Health::new(5000.0)));
        host.borrow().bind_entity(0x10, e);
        let before = host.borrow().object_health(0x10).expect("the bound entity has its Health");
        let out = sh
            .eval::<(bool, bool)>(
                r#"
                local uGuid, sNodeName = __guid(0x10), "Slice2B"
                local uNodeNameHash = String.GetHash(sNodeName)
                local sent = false
                if Object.GetNodeHealth(uGuid, sNodeName) > 0 then
                  sent = (select('#', ObjectState.SendDamage(uGuid, uNodeNameHash, 1)) == 0)
                end
                return sent, Object.GetNodeHealth(uGuid, "Slice9") > 0
                "#,
            )
            .unwrap();
        assert_eq!(out, (true, false), "a good SendDamage answers nothing (zero results, not nil); a node without health is not damaged");
        assert_eq!(host.borrow().object_health(0x10).map(f32::to_bits), Some(before.to_bits()), "the object's whole health is untouched");
        assert_eq!(sh.eval::<Option<bool>>(r#"return ObjectState.SendDamage(__guid(0x10), 1, 5000)"#).unwrap(), None, "an old (guid, amount) call is a bad read: nil");
        assert_eq!(host.borrow().object_health(0x10).map(f32::to_bits), Some(before.to_bits()));
    }

    /// ObjectState emitters/state, Face expression, and Report lifecycle drive real host state.
    #[test]
    fn game_lua_objectstate_face_report() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // Emitters + state-machine state.
        // `0x5D2CE0`: SetState reads (guid, node hash, state hash); a string is a bad read, which answers nil.
        sh.exec(r#"ObjectState.StartEmitter(__guid(0x10), "smoke")"#, "@os").unwrap();
        assert!(host.borrow().object_emitter_active(0x10, "smoke"));
        assert_eq!(sh.eval::<Option<bool>>(r#"return ObjectState.SetState(__guid(0x10), "Damaged")"#).unwrap(), None);
        assert_eq!(host.borrow().object_sm_state(0x10), "");
        sh.exec(r#"ObjectState.StopEmitter(__guid(0x10), "smoke")"#, "@os").unwrap();
        assert!(!host.borrow().object_emitter_active(0x10, "smoke"));

        // Face, under the namespace's name, `Animation`: with no archive attached a bind answers false, and an
        // expression (the five arguments `mrxactionhijack` passes) does not go to the face component (`0x5ADE80`).
        assert_eq!(sh.eval::<Option<bool>>(r#"return Animation.BindFaceAnimSet(__guid(0x20), "mattias_faces")"#).unwrap(), Some(false));
        sh.exec(r#"Animation.PlayFacialExpression(__guid(0x20), "angry", 1, 0.5, true)"#, "@fa").unwrap();
        assert_eq!(host.borrow().face_current(0x20), "");

        // Report lifecycle finalizes the faction mood report (no infractions → 0).
        sh.exec("Report.Init({ SimultaneousReporters = 1 }); Report.SetDelay(2.0)", "@rp").unwrap();
        // No guid argument: `0x59FF50` fails and `0x5E0720` pushes nil (`0x5E0761`-`0x5E077F`).
        let none: Option<bool> = sh.eval("return Report.GetInfractions() == nil").unwrap();
        assert_eq!(none, Some(true));
        sh.exec("Report.Completed()", "@rp").unwrap();
    }

    /// `Report.GetInfractions(guid)` answers no value without a reporter record (`0x5E0799`-`0x5E07A4`), and the shipped
    /// `FinishedReporting` (`mrxfactionmanager.lua:1206-1224`, copied below) runs over that without raising. Before, the
    /// answer was a number and `pairs` raised.
    #[test]
    fn game_lua_report_get_infractions_without_a_record_answers_no_value() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        sh.exec("Report.Init({ SimultaneousReporters = 1 })", "@rp").unwrap();
        let weighted: f64 = sh
            .eval(
                r#"
                local tInfractions = Report.GetInfractions(__guid(0x1000))
                if tInfractions then
                  for item, table in pairs(tInfractions) do end
                  local nMoodAdjustment = 0
                  nMoodAdjustment = nMoodAdjustment + tInfractions.DamageObject[2] * 1
                  nMoodAdjustment = nMoodAdjustment + tInfractions.DestroyObject[2] * 25
                  nMoodAdjustment = nMoodAdjustment + tInfractions.Trespassing[2] * 20
                  nMoodAdjustment = nMoodAdjustment + tInfractions.Hijack[2] * 10
                  nMoodAdjustment = nMoodAdjustment + tInfractions.SpecialEvent[1] * tInfractions.SpecialEvent[2]
                  nMoodAdjustment = nMoodAdjustment + tInfractions.DestroyPerson[2] * 50
                  nMoodAdjustment = nMoodAdjustment + tInfractions.DamagePerson[2] * 3
                  return nMoodAdjustment
                end
                return -1
                "#,
            )
            .unwrap();
        assert_eq!(weighted, -1.0, "no reporter record is held: no value, the script's `if tInfractions` skips the weighting");
        // A bad guid: `0x59FF50` fails, nil.
        let nil_for_none: Option<bool> = sh.eval("return Report.GetInfractions(nil) == nil").unwrap();
        assert_eq!(nil_for_none, Some(true));
    }

    /// `Report.GetInfractions(guid)` of a reporter with a full agent (`0x58DBB0`) answers the seven slots of his record, as
    /// `{ [1] = count, [2] = sum }` under the keys of `0x5E0720`; the shipped `FinishedReporting` weighting (copied) runs
    /// over them without raising and, for one who witnessed nothing, adds nothing.
    #[test]
    fn game_lua_report_get_infractions_of_a_live_reporter_is_seven_pairs() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let ai = host.borrow().ai_world();
        {
            let mut rng = mercs2_core::random::Lcg::game();
            let inputs = |_: u32| Ok(crate::ai::AgentInputs { transform: None, anchor: None, seat: None, perception: None, carrier: 0, carrier_perception: None });
            ai.borrow_mut().request_full_agent(0x1000, crate::ai::AgentReadiness::Ready, &mut crate::ai::AgentBuild { rng: &mut rng, inputs: &inputs }).unwrap();
        }
        let lua = r#"
            local t = Report.GetInfractions(__guid(0x1000))
            local n = 0
            for item, pair in pairs(t) do n = n + 1 end
            return n * 1000 + t.DestroyPerson[2] * 50 + t.SpecialEvent[1] * t.SpecialEvent[2] + t.DamagePerson[1] + t.DestroyObject[2] * 25
            "#;
        assert_eq!(sh.eval::<f64>(lua).unwrap(), 7000.0, "seven keys, every count and sum zero");
        let agent = ai.borrow().state_record(0x1000).and_then(|r| r.agent).unwrap();
        ai.borrow_mut().agent_mut(agent).infractions.record(6, 3.0);
        ai.borrow_mut().agent_mut(agent).infractions.record(2, 2.0);
        assert_eq!(sh.eval::<f64>(lua).unwrap(), 7000.0 + 100.0 + 1.0 * 3.0, "DestroyPerson sum 2 x 50, SpecialEvent 1 x 3");
        assert!(sh.eval::<bool>("return Report.GetInfractions(__guid(0x1001)) == nil").unwrap(), "no agent: no values");
    }

    /// `Player.Set*` mode gates take `(handle, value)` and are **observable by their getters**.
    ///
    /// The flag is argument 2. A gate that read argument 1 — the player handle — as its flag would,
    /// through mlua's Lua-truthiness conversion (`_ => true`), always see `true`, so passing `false`
    /// would *set* the gate. `mrxutil.lua:975` calls `SetCinematicMode(uPlayer, false)`.
    #[test]
    fn game_lua_player_mode_gates_take_a_handle_and_a_value() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        // The join's bind (`mrxplayer.lua:193`): only a bound player is local (`FUN_006CD960`).
        sh.exec("Player.BindToLocal(0, 0)", "@join").unwrap();

        // The shipped shape: the player handle first, then the value.
        sh.exec(
            "local p = Player.GetLocalPlayer() \
             Player.SetInputEnabled(p, false) \
             Player.SetCinematicMode(p, true) \
             Player.SetHealthClamp(p, true) \
             Player.SetGrappleEnabled(p, true)",
            "@pl",
        )
        .unwrap();

        {
            let h = host.borrow();
            let players = h.player();
            let p = players.roster.local().expect("a local player");
            assert!(!p.input_enabled, "SetInputEnabled(p, false) must DISABLE input");
            assert!(p.in_cinematic_mode(), "cinematic on");
            assert!(p.health_clamp);
            assert!(p.grapple_enabled);
            assert!(!p.in_pmc, "a gate nobody set stays at its resting value");
        }

        // ...and the getter agrees with the setter, which `InCinematicMode` could not do before (it
        // returned a hardcoded `false` while the setter wrote to a store nothing read).
        let cine: bool = sh.eval("return Player.InCinematicMode(Player.GetLocalPlayer())").unwrap();
        assert!(cine, "InCinematicMode must observe SetCinematicMode");

        // `0x006A22B0` (body `0x2475740`): "on" makes the mode only where there is none; "on" while it exists releases
        // it, and "off" with none does nothing. The mode exists at this point.
        for (on, exists) in [(true, false), (true, true), (false, false), (false, false)] {
            sh.exec(&format!("Player.SetCinematicMode(Player.GetLocalPlayer(), {on})"), "@pl").unwrap();
            let cine: bool = sh.eval("return Player.InCinematicMode(Player.GetLocalPlayer())").unwrap();
            assert_eq!(cine, exists, "after SetCinematicMode(p, {on})");
        }
    }

    /// `SetAimMode`/`SetHealthClamp` must tolerate a **nil** handle: `hero.lua:42,109,424` calls
    /// `Player.SetAimMode(Player.GetSecondaryPlayer(), true)`, and there is no second player in
    /// single-player. Typed `f32`, these raised.
    #[test]
    fn game_lua_mode_gates_tolerate_a_nil_second_player() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        // The join's bind (`mrxplayer.lua:193`): only a bound player is local (`FUN_006CD960`).
        sh.exec("Player.BindToLocal(0, 0)", "@join").unwrap();

        assert!(
            sh.eval::<Option<i64>>("return Player.GetSecondaryPlayer()").unwrap().is_none(),
            "single-player has no second player"
        );
        // Must not raise, and must not touch the primary.
        sh.exec(
            "Player.SetAimMode(Player.GetSecondaryPlayer(), false) \
             Player.SetHealthClamp(Player.GetSecondaryPlayer(), true)",
            "@pl",
        )
        .expect("a nil handle is a silent no-op, not a Lua error");

        let h = host.borrow();
        let players = h.player();
        let p = players.roster.local().unwrap();
        // The primary keeps the constructor's aim mode (1, `0x006A01C3`).
        assert_eq!(p.aim_mode, 1, "the absent player's write must not land on the primary");
        assert!(!p.health_clamp);
    }

    /// The recorded-command bindings (record_all / sound_cmd / net_event) capture the game's calls as
    /// real intents AND emit `[bind]` app-log lines — the ground-truth that the surface is live.
    #[test]
    fn game_lua_recorded_bindings_capture_and_log() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);

        // A generic script_cmd (Ai spawner control), a net_event, and a sound_cmd.
        sh.exec("Ai.SetRoadSpawning(true)", "@r").unwrap();
        sh.exec(r#"Net.SendEvent_Fanfare("victory", 3)"#, "@r").unwrap();
        sh.exec(r#"Sound.SetSourceEnterMusic("china_theme")"#, "@r").unwrap();

        let h = host.borrow();
        assert!(h.script_cmds.iter().any(|(v, _)| v == "Ai.SetRoadSpawning"), "Ai.SetRoadSpawning recorded");
        assert!(h.net_events.iter().any(|(v, a)| v == "SendEvent_Fanfare" && a == &["victory", "3"]), "net event recorded with args");
        assert!(h.sound_cmds.iter().any(|(v, a)| v == "SetSourceEnterMusic" && a == &["china_theme"]), "sound cmd recorded with args");
    }

    /// `Pg.LoadLayer` makes the request on the registry and tracks its callback; the pump's tracker
    /// poll fires it only once the layer record completes, with the callback data unpacked first —
    /// `_LayerStatusChange(sRequestType, sLayerName, sLayerType, bSuccess)` registered with `{"Load"}`
    /// (`mrxlayermanager.lua:204, 224, 245`). A failed load completes with `bSuccess` false.
    #[test]
    fn pg_loadlayer_fires_completion_callback() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        let guids = host.borrow().guids();

        let accepted: bool = sh.eval(r#"
            _fired = {}
            local function cb(req, name, typ, success) _fired[#_fired + 1] = { req, name, typ, success } end
            return Pg.LoadLayer("testlayer", true, cb, {"Load"}) and Pg.LoadLayer("missinglayer", false, cb, {"Load"})
        "#).unwrap();
        assert!(accepted, "LoadLayer accepted");
        assert_eq!(
            guids.borrow_mut().take_layer_ops(),
            vec![(mercs2_core::LayerOp::Load, pandemic_hash_m2("testlayer")), (mercs2_core::LayerOp::Load, pandemic_hash_m2("missinglayer"))],
            "the requests reach the registry"
        );
        assert!(guids.borrow().layer(pandemic_hash_m2("testlayer")).is_some_and(|r| r.dynamic), "bDynamic marks the record");

        // Nothing loaded yet: the poll keeps both pending.
        pump_resident(&sh, &host, 0.1);
        assert_eq!(sh.eval::<i64>("return #_fired").unwrap(), 0, "pending until the layer record completes");

        // The executor loads one and fails the other (status 2 / 3, as `StreamingWorld` does).
        guids.borrow_mut().layer_mut(pandemic_hash_m2("testlayer")).status = 2;
        guids.borrow_mut().layer_mut(pandemic_hash_m2("missinglayer")).status = 3;
        pump_resident(&sh, &host, 0.1);
        let fired: String = sh
            .eval("local o = {} for i, f in ipairs(_fired) do o[i] = table.concat({f[1], f[2], f[3], tostring(f[4])}, ',') end return table.concat(o, ';')")
            .unwrap();
        assert_eq!(fired, "Load,testlayer,layer,true;Load,missinglayer,layer,false");
        pump_resident(&sh, &host, 0.1);
        assert_eq!(sh.eval::<i64>("return #_fired").unwrap(), 2, "each request fires once");
    }

    /// The resident host (K1) stays alive across frames and `pump_resident` advances the Lua event
    /// system without error. Without a streaming world a `Pg.Spawn` of a template is an error; a name
    /// that names no template is nil (no key taken) whatever is attached.
    #[test]
    fn resident_host_pumps_and_spawns_need_a_world() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = resident_script_host(host.clone()).expect("resident host starts");
        let before = host.borrow().guids().borrow_mut().mint_runtime();

        assert!(sh.eval::<bool>(r#"return Pg.Spawn("no such template", 10, 0, 20, 0, false, true) == nil"#).unwrap());
        assert_eq!(host.borrow().guids().borrow_mut().mint_runtime(), before + 1, "an unresolved name takes no key");
        host.borrow().guids().borrow_mut().register_name(pandemic_hash_m2("Veyron"), 0x8000_85BA);
        let err = sh.exec(r#"Pg.Spawn("Veyron", 10, 0, 20, 0, false, true)"#, "@t").unwrap_err();
        assert!(format!("{err:?}").contains("no streaming world is attached"), "{err:?}");

        // The per-frame pump runs the Lua event/timer system without error.
        pump_resident(&sh, &host, 1.0 / 60.0);
    }

    /// A script error in the frame is logged and the game goes on, as the exe drops a Lua error: a state-change
    /// handler that raises does not stop the next one, a timer that raises does not end the pump, and an engine
    /// level error is counted once per message.
    #[test]
    fn a_script_error_in_the_frame_is_logged_and_the_game_goes_on() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = resident_script_host(host.clone()).expect("resident host starts");
        sh.exec(
            r#"seen = {}
               Event.CreatePersistent(Event.GameStateChange, {"cinematic", "enter"}, function() error("handler one fails") end)
               Event.CreatePersistent(Event.GameStateChange, {"cinematic", "enter"}, function() table.insert(seen, "two") end)
               Event.Create(Event.TimerRelative, {0.01}, function() error("timer fails") end)
               Event.Create(Event.TimerRelative, {0.01}, function() table.insert(seen, "timer two") end)
               Sys.RequestGameState("cinematic")"#,
            "@t",
        )
        .unwrap();
        service_play_states(&sh, &host, true, 1.0 / 60.0);
        pump_resident(&sh, &host, 0.1);
        assert_eq!(sh.eval::<String>(r#"return table.concat(seen, ",")"#).unwrap(), "two,timer two");
        lua_error(format_args!("test error for the count"));
        lua_error(format_args!("test error for the count"));
        assert!(lua_error_counts().iter().any(|(k, n)| k == "test error for the count" && *n == 2));
        let handler_errors = mercs2_script::attribution::handler_error_counts();
        assert!(handler_errors.iter().any(|(_, m, _)| m.contains("handler one fails")), "{handler_errors:?}");
        assert!(handler_errors.iter().any(|(_, m, _)| m.contains("timer fails")), "{handler_errors:?}");
    }

    /// `ChangeShellState(true)` (`0x5C3740`) makes the pump (`0x4C09CC`) hand the keyboard's menu actions to the
    /// input record every frame; `false` stops it after the frames already given.
    #[test]
    fn change_shell_state_turns_the_menu_keys_on_in_the_pump() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = resident_script_host(host.clone()).expect("resident host starts");
        service_play_states(&sh, &host, true, 1.0 / 60.0);
        assert!(!host.borrow_mut().menu_keys(), "no menu keys before");
        sh.exec("LTILibName.ChangeShellState(true)", "@t").unwrap();
        service_play_states(&sh, &host, true, 1.0 / 60.0);
        assert!(host.borrow_mut().menu_keys(), "the pump gives the menu keys");
        sh.exec("LTILibName.ChangeShellState(false)", "@t").unwrap();
        for _ in 0..3 {
            host.borrow_mut().menu_keys();
        }
        service_play_states(&sh, &host, true, 1.0 / 60.0);
        assert!(!host.borrow_mut().menu_keys(), "off: no more");
    }

    /// `unloading` (`0x4BB030` / `0x4BB230`): requests made while it is current are dropped (`0x5E4AF0`); it waits on
    /// `Pg.ResetSingletonDone`, on 6 frames and on RunFrame's device answer, then asks for `shell` and play leaves.
    #[test]
    fn the_unloading_steps_end_in_the_shell() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = resident_script_host(host.clone()).expect("resident host starts");
        host.borrow_mut().set_shell_latches(crate::shell::ShellLatches { start_shell_sent: true, signin: 4, ..crate::shell::ShellLatches::IMAGE });
        sh.exec(r#"Sys.SetSkipMission("") Sys.RequestGameState("unloading")"#, "@t").unwrap();
        service_play_states(&sh, &host, true, 1.0 / 60.0);
        assert!(host.borrow().paused(), "the unloading stops the time");
        assert!(!host.borrow().shell_latches().start_shell_sent, "0x4BB045 clears [0x1175FBC]");
        assert_eq!(host.borrow().shell_latches().signin, 4, "the sign-in stays");
        assert_eq!(host.borrow().loading_screen(), Some(true), "and shows the loading screen");
        sh.exec(r#"Sys.RequestGameState("ingame")"#, "@t").unwrap();
        for _ in 0..20 {
            service_play_states(&sh, &host, true, 1.0 / 60.0);
        }
        assert!(!host.borrow_mut().take_front_end_request(), "the reset of the scripts is waited for");
        assert_eq!(host.borrow().play_state.as_ref().map(|s| s.0.clone()), Some("unloading".to_string()), "ingame was dropped");
        sh.exec("Pg.ResetSingletonDone()", "@t").unwrap();
        for _ in 0..30 {
            service_play_states(&sh, &host, true, 1.0 / 60.0);
        }
        assert!(host.borrow_mut().take_front_end_request(), "the shell ends play");
        assert!(!host.borrow().paused(), "the unloading's exit lets the time run");
    }

    /// `Gui.OnShellLoaded` (`0x6153F0`): with no sign-in the front end waits for press start; after one (and a pad that
    /// pressed start) it runs the sign-in check by itself; with the pad cleared to -1 it does not.
    #[test]
    fn a_loaded_shell_signs_in_again_only_after_a_sign_in() {
        use crate::shell::ShellLatches;
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = resident_script_host(host.clone()).expect("resident host starts");
        sh.exec("Gui.OnShellLoaded()", "@t").unwrap();
        assert!(!host.borrow_mut().widgets().take_signin(), "the boot: press start");
        host.borrow_mut().set_shell_latches(ShellLatches { signin: 1, ..ShellLatches::IMAGE });
        sh.exec("Gui.OnShellLoaded()", "@t").unwrap();
        assert!(host.borrow_mut().widgets().take_signin(), "after a leave: the sign-in check");
        assert_eq!(host.borrow().shell_latches().signin, 4, "0x615435");
        host.borrow_mut().set_shell_latches(ShellLatches { signin: 4, start_pad: -1, ..ShellLatches::IMAGE });
        sh.exec("Gui.OnShellLoaded()", "@t").unwrap();
        assert!(!host.borrow_mut().widgets().take_signin(), "no pad: nothing");
    }

    /// `messageQuitGame` (`0x6168F0` → `0x615680`) asks through `onlineMessage` on the menu's widget the profile
    /// manager holds (`0x636280(widget, 0)`), and through `onlineError` on a widget the shell finder gave it
    /// (`+0xA865`); `messageButton` closes box `0x10` (`0x615A10`); while it is up start does not leave the pause.
    #[test]
    fn the_quit_question_goes_through_the_profile_managers_widget() {
        let mut h = GameScriptHost::new("vz");
        let invokes = |h: &mut GameScriptHost| -> Vec<(u64, String, usize)> {
            h.widgets()
                .take_flash_requests()
                .into_iter()
                .filter_map(|(w, r)| match r {
                    mercs2_ui::FlashRequest::Invoke { name, args } => Some((w, name, args.len())),
                    _ => None,
                })
                .collect()
        };
        h.profile_manager_widget(Some(7), false);
        invokes(&mut h);
        assert!(h.message_command("messageQuitGame", "true"));
        assert!(h.message_box_open());
        // The sixth argument is the movie's `MessageGoTo`: its YES sends `quitGame` only for "messageQuitGame".
        let go_to: Vec<_> = h
            .widgets()
            .take_flash_requests()
            .into_iter()
            .filter_map(|(w, r)| match r {
                mercs2_ui::FlashRequest::Invoke { name, args } => Some((w, name, args.len(), args.get(5).cloned())),
                _ => None,
            })
            .collect();
        assert_eq!(go_to, [(7, "onlineMessage".to_string(), 8, Some(mercs2_ui::FlashArg::Text("messageQuitGame".into())))]);
        assert!(h.message_command("messageQuitGame", "true"));
        assert!(invokes(&mut h).is_empty(), "the same question stays up");
        assert!(h.message_button("2"));
        assert!(!h.message_box_open());
        assert_eq!(invokes(&mut h), [(7, "onlineMessageClose".to_string(), 0)]);
        h.profile_finder(Some(9));
        h.message_command("messageQuitGame", "true");
        assert_eq!(invokes(&mut h), [(9, "onlineError".to_string(), 8)]);
        assert!(!h.message_command("closePause", "true"), "not one of 0x6168F0's commands");
    }

    /// The pause chain as the original plays it (`scenes/menus/pause_look`, `input_probe`): a start press in `ingame`
    /// asks for `pause` (`0x2485CA0`), whose enter stops the game's time and tells the GUI `("Pause", "Enter")`; in
    /// `pause` the pad's buttons go to the GUI as one `ControllerInput` for no player, and start asks for `ingame`,
    /// whose change tells the GUI the pause exited and lets the time run.
    #[test]
    fn a_start_press_pauses_the_game_and_the_pause_sends_the_buttons_to_the_gui() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        *host.borrow_mut().player_mut() = mercs2_player::PlayerWorld::single_player(0x000A_0002);
        let sh = resident_script_host(host.clone()).expect("resident host starts");
        sh.exec(
            r#"seen = {}
               Event.CreatePersistent(Event.GuiGameStateChange, {}, function(a, b) table.insert(seen, tostring(a) .. ":" .. tostring(b)) end, {})
               Sys.RequestGameState("ingame")"#,
            "@t",
        )
        .unwrap();
        let seen = || sh.eval::<String>(r#"return table.concat(seen, " ")"#).unwrap();
        let dt = 1.0 / 60.0;
        let press = |bits: u64| mercs2_script::EngineHost::set_pad_bits(&mut *host.borrow_mut(), bits, bits, 0);
        service_play_states(&sh, &host, true, dt);
        assert_eq!(seen(), "Enter:nil", "the GUI names no ingame state (0x5F0750): its handlers get the phase alone");
        press(1 << 23);
        service_play_states(&sh, &host, true, dt);
        assert!(!host.borrow().paused(), "the request is served on the next pump");
        press(0);
        service_play_states(&sh, &host, true, dt);
        assert!(host.borrow().paused());
        assert_eq!(seen(), "Enter:nil Exit:nil Pause:Enter");
        assert!(host.borrow_mut().take_menu_pad_reset(), "the pause enter resets the pad");
        assert!(host.borrow_mut().menu_keys(), "the pause reads the menu keys");
        // Down (12) and the confirm button (6) newly down, 8 let go.
        mercs2_script::EngineHost::set_pad_bits(&mut *host.borrow_mut(), 1 << 12 | 1 << 6, 1 << 12 | 1 << 6, 1 << 8);
        service_play_states(&sh, &host, true, dt);
        let posts = std::mem::take(&mut host.borrow_mut().gui_posts);
        assert_eq!(
            posts,
            [GuiPost {
                event_type: "ControllerInput",
                player: None,
                fields: vec![("ButtonPress".into(), 6.0), ("ButtonPress1".into(), 12.0), ("ButtonReleased".into(), 8.0)],
                texts: Vec::new(),
            }]
        );
        press(1 << 23);
        service_play_states(&sh, &host, true, dt);
        assert!(host.borrow().gui_posts.is_empty(), "a start press asks for ingame and sends nothing");
        press(0);
        service_play_states(&sh, &host, true, dt);
        assert!(!host.borrow().paused());
        assert_eq!(seen(), "Enter:nil Exit:nil Pause:Enter Pause:Exit Enter:nil");
    }

    /// `SetPlayerPDAWidget` asks for the `pda` state, whose enter stops the time; a 0 widget asks for `ingame` only
    /// from `pda` (`0x5BA646`); the GUI's queue holds no more than 0x41 events.
    #[test]
    fn the_pda_widget_moves_the_game_state_and_the_gui_queue_is_capped() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = resident_script_host(host.clone()).expect("resident host starts");
        sh.exec(r#"Sys.RequestGameState("ingame")"#, "@t").unwrap();
        service_play_states(&sh, &host, true, 1.0 / 60.0);
        host.borrow_mut().set_player_pda_widget(7, 0);
        assert!(host.borrow().pending_game_states.is_empty(), "a 0 widget outside pda asks for nothing");
        host.borrow_mut().set_player_pda_widget(7, 42);
        service_play_states(&sh, &host, true, 1.0 / 60.0);
        assert!(host.borrow().paused());
        assert!(host.borrow_mut().menu_keys(), "the pda reads the menu keys");
        host.borrow_mut().set_player_pda_widget(7, 0);
        service_play_states(&sh, &host, true, 1.0 / 60.0);
        assert!(!host.borrow().paused());
        let post = || GuiPost { event_type: "TogglePDA", player: Some(7), fields: Vec::new(), texts: Vec::new() };
        let taken = (0..70).filter(|_| host.borrow_mut().post_gui(post())).count();
        assert_eq!(taken, 0x41);
    }

    /// The map's `destinationMarker` sets the PDA player's GPS target and posts `SetGPSDest` (`0x6A0E30`); `Player.ClearGPS`
    /// reaches `0x6A0FB0` through the host seam and posts `ClearGPSDest`.
    #[test]
    fn the_beacon_sets_and_clear_gps_clears_the_gps_target() {
        assert_eq!(scan_two_ints(" -2784,-1236"), (Some(-2784), Some(-1236)));
        assert_eq!(scan_two_ints("7, 9"), (Some(7), Some(9)));
        assert_eq!(scan_two_ints("[1,2]"), (None, None));
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = resident_script_host(host.clone()).expect("resident host starts");
        host.borrow_mut().set_gps_target("4,8");
        assert!(host.borrow().gui_posts.is_empty(), "no PDA player, nothing");
        host.borrow_mut().pda_player = Some(7);
        host.borrow_mut().set_gps_target("-2784,-1236");
        let set = GuiPost { event_type: "SetGPSDest", player: Some(7), fields: vec![("PosX".into(), -2784.0), ("PosZ".into(), -1236.0)], texts: Vec::new() };
        assert_eq!(host.borrow().gui_posts.last(), Some(&set));
        let before = host.borrow().gui_posts.len();
        sh.exec("Player.ClearGPS(Player.GetLocalPlayer())", "@t").unwrap();
        assert_eq!(host.borrow().gui_posts.len(), before, "a player the roster does not hold: the binding stops before 0x6A0FB0");
        mercs2_script::EngineHost::clear_gps(&mut *host.borrow_mut(), 7);
        assert_eq!(host.borrow().gui_posts.last(), Some(&GuiPost { event_type: "ClearGPSDest", player: Some(7), fields: Vec::new(), texts: Vec::new() }));
    }

    #[test]
    fn controller_input_names_its_fields_as_the_engine_counts_them() {
        assert_eq!(GuiPost::controller_input(Some(3), &[], &[], &[]), None);
        let post = GuiPost::controller_input(Some(3), &[10], &[1, 2], &[("LeftAnalogX", -0.25)]).unwrap();
        let names: Vec<&str> = post.fields.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["ButtonPress", "ButtonReleased", "ButtonReleased1", "LeftAnalogX"]);
    }

    /// In play the state the scripts ask for becomes current, the one before it exiting; a current
    /// `WaitForStreaming` moves on to `ingame` once it is more than 20 ticks old with the world
    /// settled, and handlers hear a state whatever case they or the request spelled it in.
    #[test]
    fn play_states_change_as_asked_and_a_streaming_wait_ends_when_the_world_settles() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = resident_script_host(host.clone()).expect("resident host starts");
        sh.exec(
            r#"seen = {}
               for _, t in ipairs({{"cinematic", "Enter"}, {"Cinematic", "exit"}, {"WaitForStreaming", "enter"},
                                   {"waitforstreaming", "Exit"}, {"ingame", "enter"}}) do
                 Event.CreatePersistent(Event.GameStateChange, t, function() table.insert(seen, t[1] .. ":" .. t[2]) end)
               end
               Sys.RequestGameState("cinematic")
               Sys.RequestGameState("WaitForStreaming")"#,
            "@t",
        )
        .unwrap();
        let seen = || sh.eval::<String>(r#"return table.concat(seen, " ")"#).unwrap();
        let dt = 1.0 / 60.0;
        service_play_states(&sh, &host, true, dt);
        let entered = "cinematic:Enter Cinematic:exit WaitForStreaming:enter";
        assert_eq!(seen(), entered, "nothing exits before the first state; the second request exits the first");
        // Settled from the start: the wait still holds for its first 20 ticks.
        for _ in 0..19 {
            service_play_states(&sh, &host, true, dt);
        }
        assert_eq!(seen(), entered);
        // Unsettled past them: it holds.
        for _ in 0..30 {
            service_play_states(&sh, &host, false, dt);
        }
        assert_eq!(seen(), entered);
        assert!(sh.eval::<bool>("return Sys.IsLoadingOrStreaming()").unwrap(), "the wait is the current state");
        // Settled: it asks for `ingame`, which the next tick enters.
        service_play_states(&sh, &host, true, dt);
        service_play_states(&sh, &host, true, dt);
        assert!(!sh.eval::<bool>("return Sys.IsLoadingOrStreaming()").unwrap(), "`ingame` is neither");
        assert_eq!(seen(), format!("{entered} waitforstreaming:Exit ingame:enter"));

        // A wait the world never settles for gives up after 120 s.
        sh.exec(r#"seen = {} Sys.RequestGameState("waitforstreaming")"#, "@t").unwrap();
        for _ in 0..119 {
            service_play_states(&sh, &host, false, 1.0);
        }
        assert_eq!(seen(), "WaitForStreaming:enter");
        for _ in 0..3 {
            service_play_states(&sh, &host, false, 1.0);
        }
        assert_eq!(seen(), "WaitForStreaming:enter waitforstreaming:Exit ingame:enter");
    }

    /// The engine's loading screen is the `loading` state's, up from the scripts' request for it
    /// until their `Gui.OnGlobalExit`; `Net.SetLoadingScreen` does not move it.
    #[test]
    fn the_loading_screen_is_the_loading_states_until_the_global_exit() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = resident_script_host(host.clone()).expect("resident host starts");
        assert_eq!(host.borrow().loading_screen(), None);
        sh.exec(r#"Net.SetLoadingScreen(true)"#, "@t").unwrap();
        assert_eq!(host.borrow().loading_screen(), None);
        sh.exec(r#"Sys.RequestGameState("Loading")"#, "@t").unwrap();
        assert_eq!(host.borrow().loading_screen(), Some(true));
        sh.exec(r#"Net.SetLoadingScreen(false)"#, "@t").unwrap();
        assert_eq!(host.borrow().loading_screen(), Some(true));
        sh.exec("Gui.OnGlobalExit()", "@t").unwrap();
        assert_eq!(host.borrow().loading_screen(), Some(false));
    }

    /// The base-game hero teleport is `Object.SetPosition(Player.GetLocalCharacter(), x, y, z)`
    /// (mrxutil.lua:328). It moves the character the local player controls, and the hero's position —
    /// where the loop starts the player — is that character's.
    #[test]
    fn lua_teleport_via_object_setposition_moves_the_hero() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let hero = u32::try_from(host.borrow().hero_key()).expect("the hero is a u32 key");
        host.borrow().guids().borrow_mut().set_scene(hero, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 0 });
        let sh = resident_script_host(host.clone()).expect("resident host");
        // The join's bind (`mrxplayer.lua:193`): only a bound player is local (`FUN_006CD960`).
        sh.exec("Player.BindToLocal(0, 0)", "@join").unwrap();
        // Exactly what MrxUtil._TeleportHero does: move the local character to a world position.
        sh.exec(
            "Object.SetPosition(Player.GetLocalCharacter(), 3794.0, 451.0, -3911.0, false)",
            "@teleport",
        )
        .unwrap();
        assert_eq!(host.borrow().hero_position(), Some([3794.0, 451.0, -3911.0]));
    }

    /// `Pg.LoadGame("InitialSaveData")` (`0x5A4520`) hands the master's `LoadSingleton` the table the profile's
    /// own save loads to, and answers false for a new game, which picks the new-game branch. The load clears
    /// the profile mark (`0x5A456F`), so a second load is a new game's.
    #[test]
    fn the_initial_load_hands_load_singleton_the_saves_own_table() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let Some(sh) = resident_script_host(host.clone()) else {
            return eprintln!("[skip] decompiled Lua corpus not present");
        };
        EngineHost::sys_set_master_script_name(&mut *host.borrow_mut(), "Master");
        sh.exec("_MODULES.master = { LoadSingleton = function(t) __boot_save_state = t end }", "@t").unwrap();

        sh.exec("assert(Pg.LoadGame('InitialSaveData') == false, 'no save = new game') assert(__boot_save_state == nil)", "@t").unwrap();

        // A hub save (Jen, after the PMC takeover): the flow tables as `SaveSingleton` wrote them,
        // including the in-progress PmcJob001's own save blob, and no `tRetryLocations`, so
        // `LoadSingleton` takes its `{Pmc_Entry1,Pmc_Entry2}` + `_bPmcRequired` path.
        let hub = fixture_save("auto_6A447BF8.profile");
        assert!(hub.retry_locations.is_empty(), "a hub save carries no retry locations");
        host.borrow_mut().set_boot_save_state(Some(hub));
        sh.exec("assert(Pg.LoadGame('InitialSaveData') == true, 'a save = resume') assert(Pg.LoadIsRetry() == false)", "@t").unwrap();
        sh.exec(
            "local s = __boot_save_state\n\
             assert(s, 'save table must be published')\n\
             assert(s.tFlowData.tMyFlowData.VzaCon001, 'HasKey(\"VzaCon001\") must be true')\n\
             assert(s.tFlowData.tCulledBindings[1] == 'Start', 'culled bindings are a 1-based array')\n\
             assert(s.tFlowData.tCulledBindings[2] == 'VzaCon001', 'order preserved')\n\
             assert(type(s.tFlowData.tActiveMissions.PmcJob001.tCollected) == 'table', 'a mission keeps its own save blob')\n\
             assert(s.tRetryLocations == nil, 'a hub save must publish NO tRetryLocations (Pmc_Entry1 path)')",
            "@t",
        )
        .unwrap();
        sh.exec("__boot_save_state = nil assert(Pg.LoadGame('InitialSaveData') == false and __boot_save_state == nil, 'the mark is spent')", "@t").unwrap();

        // A mid-contract save (Chris, before the takeover): `tRetryLocations` is the save's checkpoint
        // marker array, so `LoadSingleton` takes its in-world checkpoint branch instead of `Pmc_Entry1`.
        host.borrow_mut().set_boot_save_state(Some(fixture_save("Chris Jacobs_6A499ED6.profile")));
        sh.exec(
            "assert(Pg.LoadGame('InitialSaveData') == true, 'a mid-contract save = resume')\n\
             local s = __boot_save_state\n\
             assert(s, 'save table must be published')\n\
             assert(s.tRetryLocations[1] == 'PmcCon001_Start1', 'checkpoint marker carried, 1-based')",
            "@t",
        )
        .unwrap();
    }

    /// `Pg.SaveGame("retry")` (`0x5A4050`) packs the master's `SaveSingleton()` into the retry buffer; `Pg.LoadGame("retry")`
    /// sets `Pg.LoadIsRetry` and hands `LoadSingleton` that table back. With no retry save the load answers false.
    #[test]
    fn the_retry_save_goes_round_through_the_master_script() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let Some(sh) = resident_script_host(host.clone()) else {
            return eprintln!("[skip] decompiled Lua corpus not present");
        };
        EngineHost::sys_set_master_script_name(&mut *host.borrow_mut(), "Master");
        sh.exec(
            "_MODULES.master = { SaveSingleton = function() return { nTimeElapsed = 3, tLayerData = { 'vz_state_vzacon001' } } end,\n\
                                 LoadSingleton = function(t) tGot = t end }",
            "@t",
        )
        .unwrap();
        sh.exec("assert(Pg.LoadGame('retry') == false and Pg.LoadIsRetry() == true, 'no retry save yet')", "@t").unwrap();
        sh.exec("assert(Pg.SaveGame('retry') == true)", "@t").unwrap();
        sh.exec(
            "assert(Pg.LoadGame('retry') == true and Pg.LoadIsRetry() == true)\n\
             assert(tGot.nTimeElapsed == 3 and tGot.tLayerData[1] == 'vz_state_vzacon001')\n\
             assert(Pg.LoadGame('InitialSaveData') == false and Pg.LoadIsRetry() == false)",
            "@t",
        )
        .unwrap();
    }

    /// The retry's `Pg.LoadGame` on a server (`0x5A457C` → `0x538E50`) revives each joined player's character at full
    /// health and posts the revive event; another load does not.
    #[test]
    fn a_retry_load_revives_the_joined_heroes() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let (hero, e) = place_named(&host, &world, 0x4000_4E98, "test_hero", [0.0, 0.0, 0.0]);
        world.borrow_mut().insert_one(e, mercs2_core::Health { cur: 0.0, max: 120.0 }).unwrap();
        {
            let host = host.borrow_mut();
            let mut players = host.player.borrow_mut();
            players.roster = mercs2_player::roster::PlayerRoster::single_player(0x4000_0001);
            mercs2_player::possession::attach_to_character(&mut players.roster, 0, hero, mercs2_player::CheatFlags::default());
        }
        let hp = |w: &Rc<RefCell<World>>| w.borrow().get::<&mercs2_core::Health>(e).unwrap().cur;
        assert_eq!(EngineHost::load_game_source(&mut *host.borrow_mut(), "SaveData"), Some(Vec::new()));
        assert_eq!(hp(&world), 0.0);
        assert!(host.borrow_mut().take_human_commands().is_empty());
        assert_eq!(EngineHost::load_game_source(&mut *host.borrow_mut(), "retry"), None);
        assert_eq!(hp(&world), 120.0);
        assert_eq!(host.borrow_mut().take_human_commands(), vec![HumanCommand::Action { guid: hero, event: crate::spawn::HSM_EVENT_4B2DE0 }]);
    }

    /// `0x5F12D0`'s row: an object with `NodeHealth` rows answers a full row; the row its kill left in the ECS answers 0s.
    #[test]
    fn an_objects_part_healths_are_its_rows_until_a_kill_leaves_zeros() {
        use crate::combat::damage::{PartHealth, RuntimeNodeHealth};
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let (guid, e) = place_named(&host, &world, 0x4000_5A01, "test_gate", [0.0, 0.0, 0.0]);
        assert_eq!(EngineHost::object_part_healths(&*host.borrow(), guid), None, "no health record: no row");
        world.borrow_mut().insert_one(e, mercs2_core::Health::new(100.0)).unwrap();
        assert_eq!(EngineHost::object_part_healths(&*host.borrow(), guid), Some(vec![]), "health but no NodeHealth: an empty row");
        let rows = vec![PartHealth::new(0x11, 100.0, 1.0, 0.0), PartHealth::new(0x22, 40.0, 1.0, 0.0)];
        host.borrow_mut().set_node_health_rows([(guid as u32, rows.clone())].into());
        assert_eq!(EngineHost::object_part_healths(&*host.borrow(), guid), Some(vec![(0x11, 100.0), (0x22, 40.0)]));
        let mut dead = RuntimeNodeHealth::new(&rows);
        dead.kill();
        world.borrow_mut().insert_one(e, dead).unwrap();
        assert_eq!(EngineHost::object_part_healths(&*host.borrow(), guid), Some(vec![(0x11, 0.0), (0x22, 0.0)]));
        assert!(EngineHost::object_has_node_health(&*host.borrow(), guid, 0x22));
        assert!(!EngineHost::object_has_node_health(&*host.borrow(), guid, 0x33), "a node the object does not declare");
    }

    /// `friendlygate.lua:73-83`: `Event.ObjectHealth {gate, node, "<", 1}` fires once its piece is dead. The kill leaves the
    /// object's RuntimeNodeHealth at 0 in the ECS (`gameplay.rs` kill path), and the host's read answers that row, so the
    /// Lua event pump reaches the callback. A node the object does not declare is not registered (`0x649440`).
    #[test]
    fn a_killed_objects_node_health_event_fires() {
        use crate::combat::damage::{PartHealth, RuntimeNodeHealth};
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        let (guid, e) = place_named(&host, &world, 0x4000_5A02, "test_gate", [0.0, 0.0, 0.0]);
        world.borrow_mut().insert_one(e, mercs2_core::Health::new(100.0)).unwrap();
        let node = mercs2_formats::hash::pandemic_hash_m2("piece1a_propattach00");
        let rows = vec![PartHealth::new(node, 100.0, 1.0, 0.0)];
        host.borrow_mut().set_node_health_rows([(guid as u32, rows.clone())].into());
        set_guid(&sh, "g", guid);
        let lua = r#"_fired = 0
            Event.CreatePersistent(Event.ObjectHealth, {g, "piece1a_propattach00", "<", 1}, function() _fired = _fired + 1 end, {g})
            local unknown = Event.Create(Event.ObjectHealth, {g, "nothere", "<", 1}, function() end)
            Event.__pump(0.1)
            return tostring(unknown == nil) .. "/" .. _fired"#;
        assert_eq!(sh.eval::<String>(lua).unwrap(), "true/0", "alive: the piece is at 100, an undeclared node is not registered");
        let mut dead = RuntimeNodeHealth::new(&rows);
        dead.kill();
        world.borrow_mut().insert_one(e, dead).unwrap();
        assert_eq!(sh.eval::<String>("Event.__pump(0.1) return tostring(_fired)").unwrap(), "1", "killed: the piece reads 0");
        world.borrow_mut().despawn(e).unwrap();
        assert_eq!(EngineHost::object_part_healths(&*host.borrow(), guid), None, "a deleted object has no row, not a full one");
    }

    /// The core proof that this is real, not a shadow: `Object.GetPosition` reads the entity's LIVE
    /// `Transform`, so moving the entity in the World (as physics/animation would) changes what the Lua
    /// binding returns — something the old `named_locations`/`spawns[]` side tables could never do.
    #[test]
    fn object_get_position_reflects_a_live_world_move() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        // A named entity at the origin.
        let (guid, e) = place_named(&host, &world, 0x000C_0002, "test_marker", [0.0, 0.0, 0.0]);
        assert_eq!(host.borrow_mut().object_get_position(guid), [0.0, 0.0, 0.0]);

        // Move it in the World (the loop's physics/anim would do this) — the binding reports the new pos.
        world.borrow().get::<&mut Transform>(e).unwrap().translation = mercs2_core::glam::Vec3::new(5.0, 6.0, 7.0);
        assert_eq!(host.borrow_mut().object_get_position(guid), [5.0, 6.0, 7.0]);

        // And name resolution + the write path round-trip through the same live entity.
        assert_eq!(host.borrow_mut().guid_by_name("Test_Marker"), guid);
        host.borrow_mut().object_set_position(guid, [1.0, 2.0, 3.0]);
        assert_eq!(host.borrow_mut().object_get_position(guid), [1.0, 2.0, 3.0]);
    }

    /// `Object.SetInvincible` / `SetUnkillable` (`0x005CE5E0`, `0x005CE6E0`) set one bit per reason in the two
    /// `RtDamageFlags` words, and the damage applier's markers follow the words: on while a word is not 0.
    #[test]
    fn set_invincible_and_unkillable_follow_their_reason_bits() {
        use mercs2_combat::damage::{Invulnerable, Unkillable};
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let (guid, e) = place_named(&host, &world, 0x000C_0010, "test_flagged", [0.0, 0.0, 0.0]);
        let marked = |w: &Rc<RefCell<World>>| (w.borrow().satisfies::<&Invulnerable>(e), w.borrow().satisfies::<&Unkillable>(e));
        assert_eq!(marked(&world), (false, false));

        // The reasons are bits: two set, one cleared, the other keeps the marker on.
        host.borrow_mut().object_set_invincible(guid, true, Some("Hijack"));
        host.borrow_mut().object_set_invincible(guid, true, Some("Fanfare"));
        assert_eq!(marked(&world), (true, false));
        assert!(host.borrow().object_get_invincible(guid, None));
        assert!(host.borrow().object_get_invincible(guid, Some("Hijack")));
        assert!(!host.borrow().object_get_invincible(guid, Some("HQ")));
        host.borrow_mut().object_set_invincible(guid, false, Some("Hijack"));
        assert_eq!(marked(&world), (true, false), "Fanfare still holds it");
        host.borrow_mut().object_set_invincible(guid, false, Some("Fanfare"));
        assert_eq!(marked(&world), (false, false));
        assert!(!host.borrow().object_get_invincible(guid, None));

        // No reason is bit 1, and an unknown name is bit 1 as well (`0x00526220` returns 1 for any other hash).
        host.borrow_mut().object_set_unkillable(guid, true, None);
        assert_eq!(marked(&world), (false, true));
        host.borrow_mut().object_set_unkillable(guid, false, Some("not a name the exe knows"));
        assert_eq!(marked(&world), (false, false));
        assert_eq!(damage_flag_mask(Some("Support")), 0x40);
        assert_eq!(damage_flag_mask(Some("MrxState")), 0x200);
        assert_eq!(damage_flag_mask(Some("Survival")), 0x10);
    }

    /// The flags a script sets before its object has an entity land on it once the entity exists
    /// ([`GameScriptHost::sync_damage_flags`], run before every gameplay step).
    #[test]
    fn damage_flags_set_before_the_entity_exists_are_synced_onto_it() {
        use mercs2_combat::damage::Invulnerable;
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        host.borrow_mut().object_set_invincible(0x000C_0011, true, None);
        let (_, e) = place_named(&host, &world, 0x000C_0011, "test_late", [0.0, 0.0, 0.0]);
        assert!(!world.borrow().satisfies::<&Invulnerable>(e));
        host.borrow().sync_damage_flags(&mut world.borrow_mut());
        assert!(world.borrow().satisfies::<&Invulnerable>(e));
    }

    /// The object-death queue: `0x400` records, a post to a full one dropped, and one walk takes `0xAA` of them in post order.
    #[test]
    fn the_object_death_queue_is_bounded_and_taken_in_order() {
        let mut host = GameScriptHost::new("vz");
        for i in 0..(OBJECT_DEATH_CAPACITY as u32 + 5) {
            host.post_object_death([i + 1, 0, 0]);
        }
        let first = host.take_pending_object_deaths(OBJECT_DEATH_FETCH);
        assert_eq!(first.len(), OBJECT_DEATH_FETCH);
        assert_eq!(first[0], [1, 0, 0]);
        assert_eq!(first[OBJECT_DEATH_FETCH - 1], [OBJECT_DEATH_FETCH as u32, 0, 0]);
        let rest = host.take_pending_object_deaths(usize::MAX);
        assert_eq!(rest.len(), OBJECT_DEATH_CAPACITY - OBJECT_DEATH_FETCH, "the five past the capacity were dropped");
    }

    /// The ObjectDeath registration's fire (`0x005F19B0`): the callback gets its own arguments, then the record's
    /// `{guid, word4, word8}` (a 0 word is nil), once per record; another object's record does not fire it.
    #[test]
    fn an_object_death_record_fires_its_registration_once_with_the_record_words() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let (victim, _) = place_named(&host, &world, 0x000C_0012, "test_victim", [0.0, 0.0, 0.0]);
        let (killer, _) = place_named(&host, &world, 0x000C_0013, "test_killer", [1.0, 0.0, 0.0]);
        let (other, _) = place_named(&host, &world, 0x000C_0014, "test_other", [2.0, 0.0, 0.0]);
        sh.exec(
            r#"_calls = 0
               Event.Create(Event.ObjectDeath, {Pg.GetGuidByName("test_victim")}, function(tag, v, a, b)
                 _calls = _calls + 1
                 _tag, _v, _a, _b = tag, v, a, b
               end, {"tag"})"#,
            "@death",
        )
        .unwrap();
        host.borrow_mut().post_object_death([other as u32, 0, 0]);
        pump_resident(&sh, &host, 1.0 / 60.0);
        assert_eq!(sh.eval::<i64>("return _calls").unwrap(), 0, "another object's death is not this registration's");
        host.borrow_mut().post_object_death([victim as u32, killer as u32, 0]);
        pump_resident(&sh, &host, 1.0 / 60.0);
        pump_resident(&sh, &host, 1.0 / 60.0);
        assert_eq!(sh.eval::<i64>("return _calls").unwrap(), 1, "once, and a one-shot registration is gone after it");
        assert!(sh.eval::<bool>(r#"return _tag == "tag" and _v == Pg.GetGuidByName("test_victim") and _a == Pg.GetGuidByName("test_killer") and _b == nil"#).unwrap());
    }

    /// `Event.ObjectDeath` takes an ObjectFilter handle or a label string: a death fires the registration only for a
    /// victim that passes the filter (`0x005F1960`), and a filter handle is read by reference (`0x005F79F0`).
    #[test]
    fn an_object_death_label_filter_fires_for_a_matching_victim_only() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let (soldier, _) = place_named(&host, &world, 0x000C_0030, "test_soldier", [0.0, 0.0, 0.0]);
        let (car, _) = place_named(&host, &world, 0x000C_0031, "test_car", [1.0, 0.0, 0.0]);
        host.borrow_mut().object_add_label(soldier, "human");
        host.borrow_mut().object_add_label(car, "vehicle");
        sh.exec(
            r#"_calls, _strcalls = 0, 0
               local f = ObjectFilter.Create()
               ObjectFilter.SetFilter(f, "human")
               Event.Create(Event.ObjectDeath, {f}, function(tag, v) _calls = _calls + 1; _v = v end, {"tag"})
               Event.Create(Event.ObjectDeath, {"human"}, function() _strcalls = _strcalls + 1 end)"#,
            "@death_label",
        )
        .unwrap();
        host.borrow_mut().post_object_death([car as u32, 0, 0]);
        pump_resident(&sh, &host, 1.0 / 60.0);
        pump_resident(&sh, &host, 1.0 / 60.0);
        assert_eq!(sh.eval::<i64>("return _calls + _strcalls").unwrap(), 0, "a vehicle is not a human");
        host.borrow_mut().post_object_death([soldier as u32, 0, 0]);
        pump_resident(&sh, &host, 1.0 / 60.0);
        pump_resident(&sh, &host, 1.0 / 60.0);
        assert_eq!(sh.eval::<i64>("return _calls").unwrap(), 1, "the handle fires once for the soldier");
        assert_eq!(sh.eval::<i64>("return _strcalls").unwrap(), 1, "the label string fires once for the soldier");
        assert!(sh.eval::<bool>(r#"return _v == Pg.GetGuidByName("test_soldier")"#).unwrap());
    }

    /// The second `Event.ObjectDeath` filter tests the record's second word (`0x005F1960`, `rec.+4`).
    #[test]
    fn an_object_death_second_filter_tests_the_second_word() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let (victim, _) = place_named(&host, &world, 0x000C_0032, "test_victim", [0.0, 0.0, 0.0]);
        let (car, _) = place_named(&host, &world, 0x000C_0033, "test_car", [1.0, 0.0, 0.0]);
        let (other, _) = place_named(&host, &world, 0x000C_0034, "test_other", [2.0, 0.0, 0.0]);
        sh.exec(
            r#"_calls = 0
               Event.Create(Event.ObjectDeath, {Pg.GetGuidByName("test_victim"), Pg.GetGuidByName("test_car")}, function() _calls = _calls + 1 end)"#,
            "@death_two",
        )
        .unwrap();
        host.borrow_mut().post_object_death([victim as u32, other as u32, 0]);
        pump_resident(&sh, &host, 1.0 / 60.0);
        assert_eq!(sh.eval::<i64>("return _calls").unwrap(), 0, "the second word is another object");
        host.borrow_mut().post_object_death([victim as u32, car as u32, 0]);
        pump_resident(&sh, &host, 1.0 / 60.0);
        assert_eq!(sh.eval::<i64>("return _calls").unwrap(), 1, "the second word is the car");
    }

    /// A filter handle the script passed is shared: a label set after the registration is seen by the next death.
    #[test]
    fn an_object_death_filter_is_read_by_reference() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let (soldier, _) = place_named(&host, &world, 0x000C_0035, "test_soldier", [0.0, 0.0, 0.0]);
        host.borrow_mut().object_add_label(soldier, "human");
        sh.exec(
            r#"_calls = 0
               local f = ObjectFilter.Create()
               Event.Create(Event.ObjectDeath, {f}, function() _calls = _calls + 1 end)
               ObjectFilter.SetFilter(f, "human")"#,
            "@death_ref",
        )
        .unwrap();
        host.borrow_mut().post_object_death([soldier as u32, 0, 0]);
        pump_resident(&sh, &host, 1.0 / 60.0);
        pump_resident(&sh, &host, 1.0 / 60.0);
        assert_eq!(sh.eval::<i64>("return _calls").unwrap(), 1, "the filter set after registration applies");
    }

    /// A death callback reads the host (`Object.GetPosition`, `Object.GetHealth` on its victim) during the drain. The
    /// drain takes the records out before the callbacks run, so the host is not borrowed while the callback asks it.
    #[test]
    fn an_object_death_callback_can_read_the_host() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let (victim, _) = place_named(&host, &world, 0x000C_0036, "test_victim", [3.0, 0.0, 4.0]);
        sh.exec(
            r#"_calls, _x, _hp = 0, nil, nil
               Event.Create(Event.ObjectDeath, {Pg.GetGuidByName("test_victim")}, function(v)
                   _calls = _calls + 1
                   _x = Object.GetPosition(v)
                   _hp = Object.GetHealth(v)
               end)"#,
            "@death_read",
        )
        .unwrap();
        host.borrow_mut().post_object_death([victim as u32, 0, 0]);
        pump_resident(&sh, &host, 1.0 / 60.0);
        assert_eq!(sh.eval::<i64>("return _calls").unwrap(), 1, "the callback runs once");
        assert_eq!(sh.eval::<f64>("return _x").unwrap(), 3.0, "the callback reads the victim's position");
        // The victim is placed with no Health row and no record, so `Object.GetHealth` answers nil (`0x005CBDB0`:
        // no record, not latched). The callback still ran and read the position.
        assert!(sh.eval::<bool>("return _hp == nil").unwrap(), "the victim has no health record, so GetHealth answers nil");
    }

    /// `Player.GetAnyCharacter()` is the sentinel `0xF0000000` (`FUN_005DE260` does no lookup). A death registration on it
    /// fires for the possessed player's character and not for another soldier (`FUN_005F87F0`, its `0xF0000000` arm).
    #[test]
    fn an_object_death_on_any_character_fires_for_the_player_character_only() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let (hero, _) = place_named(&host, &world, 0x000A_0003, "test_hero", [0.0, 0.0, 0.0]);
        let (soldier, _) = place_named(&host, &world, 0x000C_0037, "test_soldier", [12.0, 0.0, 0.0]);
        mercs2_player::possession::attach_to_character(
            &mut host.borrow_mut().player_mut().roster,
            0,
            hero,
            mercs2_player::CheatFlags::default(),
        );
        sh.exec(
            r#"_calls, _who = 0, nil
               Event.Create(Event.ObjectDeath, {Player.GetAnyCharacter()}, function(v) _calls = _calls + 1; _who = v end)"#,
            "@death_any",
        )
        .unwrap();
        host.borrow_mut().post_object_death([soldier as u32, 0, 0]);
        pump_resident(&sh, &host, 1.0 / 60.0);
        assert_eq!(sh.eval::<i64>("return _calls").unwrap(), 0, "a soldier who is not a player's character does not fire");
        host.borrow_mut().post_object_death([hero as u32, 0, 0]);
        pump_resident(&sh, &host, 1.0 / 60.0);
        assert_eq!(sh.eval::<i64>("return _calls").unwrap(), 1, "the player's character fires once");
        assert!(sh.eval::<bool>(r#"return _who == Pg.GetGuidByName("test_hero")"#).unwrap());
    }

    /// `Gui.GetReticlePosition` (`0x005B2E70`) answers 0 and 0.25, the height the aim ray is tilted by: the crosshair the
    /// HUD script places with it stands where the shots go.
    #[test]
    fn the_crosshair_stands_where_the_aim_ray_goes() {
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(Rc::new(RefCell::new(GameScriptHost::new("vz")))).unwrap();
        assert_eq!(sh.eval::<f64>("local x = Gui.GetReticlePosition(nil); return x").unwrap(), 0.0);
        let y = sh.eval::<f64>("local _, y = Gui.GetReticlePosition(nil); return y").unwrap();
        assert_eq!(y, f64::from(mercs2_player::ReticleState::default().offset_y));
        assert_eq!(y, 0.25);
    }

    /// `Object.GetYaw` answers the heading `Object.SetYaw` set, in degrees, and follows the live
    /// entity when something else turns it.
    #[test]
    fn object_get_yaw_reads_the_live_rotation() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let (guid, e) = place_named(&host, &world, 0x000C_0003, "test_heading", [0.0, 0.0, 0.0]);
        assert_eq!(host.borrow_mut().object_get_yaw(guid), Some(0.0));
        for degrees in [30.0f32, 90.0, 135.0, -60.0, -170.0] {
            host.borrow_mut().object_set_yaw(guid, degrees);
            let got = host.borrow_mut().object_get_yaw(guid).expect("a live entity");
            assert!((got - degrees).abs() < 1e-3, "set {degrees}, got {got}");
        }
        // A rotation written to the entity itself, with pitch in it: the heading is where +Z points.
        let turned = mercs2_core::glam::Quat::from_rotation_y(0.5) * mercs2_core::glam::Quat::from_rotation_x(0.3);
        world.borrow().get::<&mut Transform>(e).unwrap().rotation = turned;
        let ahead = turned * mercs2_core::glam::Vec3::Z;
        let want = ahead.x.atan2(ahead.z).to_degrees();
        let got = host.borrow_mut().object_get_yaw(guid).expect("a live entity");
        assert!((got - want).abs() < 1e-3, "want {want}, got {got}");
    }

    /// GetTransform (`FUN_00665AF0`) on a guid with neither an entity nor a SceneObject row is false, and
    /// `Object.GetYaw` pushes nil (`0x005CC563` → `0x005CC5B0`): the host answers `None` (the binding's nil for
    /// `None` is `mercs2_script`'s `object_get_yaw_answers_nil_in_the_three_retail_cases`).
    #[test]
    fn object_get_yaw_of_a_guid_with_no_row_is_none() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        assert_eq!(host.borrow_mut().object_get_yaw(0x000C_0005), None);
        host.borrow().guids().borrow_mut().set_scene(0x000C_0005, mercs2_core::SceneRow { pos: [0.0; 3], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 0 });
        assert_eq!(host.borrow_mut().object_get_yaw(0x000C_0005), Some(0.0), "with a row it answers");
    }

    /// An unrealized object's `Object.GetYaw` is GetTransform's slow path `FUN_00434F80` (`0x665B8C`): the
    /// row's stored i16s read back, not the float last set. The row here holds a heading of 40° as a float and
    /// one of -110° as i16s (a raw row write, which leaves the float alone).
    #[test]
    fn object_get_yaw_reads_an_unrealized_row_through_its_i16s() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let key = 0x000C_0004;
        let float = mercs2_core::glam::Quat::from_rotation_y(40f32.to_radians()).to_array();
        let stored = mercs2_core::hibernation::scene_object_quat(mercs2_core::glam::Quat::from_rotation_y((-110f32).to_radians()).to_array());
        {
            let guids = host.borrow().guids();
            let mut gm = guids.borrow_mut();
            gm.set_scene(key, mercs2_core::SceneRow { pos: [1.0, 2.0, 3.0], quat: float, template: 0, state: 0 });
            assert!(gm.write_scene_row(key, [1.0, 2.0, 3.0], stored));
        }
        let want = yaw_degrees(mercs2_core::hibernation::scene_object_rotation(stored));
        let got = host.borrow_mut().object_get_yaw(u64::from(key)).expect("a SceneObject row");
        assert_eq!(got.to_bits(), want.to_bits(), "want {want}, got {got}");
        assert!((got + 110.0).abs() < 0.01, "the i16 heading, got {got}");
        assert!((yaw_degrees(float) - got).abs() > 100.0, "the float's heading differs");
    }

    /// A bare host with the `Object` namespace: guid 10 on a row at (1, 2, 3) with the identity rotation, guid 500 on a
    /// row at (7, 8, 9) with `target_quat`, and guid 501 with no row at all.
    fn set_transform_host(target_quat: [f32; 4]) -> (Rc<RefCell<GameScriptHost>>, ScriptHost) {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        {
            let guids = host.borrow().guids();
            let mut gm = guids.borrow_mut();
            gm.set_scene(10, mercs2_core::SceneRow { pos: [1.0, 2.0, 3.0], quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 0 });
            gm.set_scene(500, mercs2_core::SceneRow { pos: [7.0, 8.0, 9.0], quat: target_quat, template: 0, state: 0 });
        }
        (host, sh)
    }

    /// The position and rotation `scene_frame` reads back for `key`'s SceneObject row.
    fn set_transform_frame(host: &Rc<RefCell<GameScriptHost>>, key: u32) -> ([f32; 3], [f32; 4]) {
        host.borrow().guids().borrow().scene_frame(key).expect("a SceneObject row")
    }

    /// `Object.SetTransformToObject(a, b)` (`0x005CD1F0`, no hardpoint) takes `b`'s own transform (`0x00665AF0`, its
    /// SceneObject row through the i16s) whole: a rotation pitched and rolled, not yaw only.
    #[test]
    fn set_transform_to_object_takes_the_target_position_and_whole_rotation() {
        let q = (mercs2_core::glam::Quat::from_rotation_x(0.6) * mercs2_core::glam::Quat::from_rotation_z(-0.4)).to_array();
        let (host, sh) = set_transform_host(q);
        let moved: Option<bool> = sh.eval("return Object.SetTransformToObject(__guid(10), __guid(500))").unwrap();
        assert_eq!(moved, Some(true), "the call returns true");
        let target = set_transform_frame(&host, 500);
        let want = mercs2_core::hibernation::scene_object_rotation(mercs2_core::hibernation::scene_object_quat(q));
        assert_eq!(target.1, want, "the target's own frame, as its i16 row reads back");
        assert!(want[0].abs() > 0.1 && want[2].abs() > 0.1, "pitched and rolled: {want:?}");
        let object = set_transform_frame(&host, 10);
        assert_eq!(object.0, [7.0, 8.0, 9.0], "the target's position");
        for k in 0..4 {
            assert!((object.1[k] - target.1[k]).abs() < 1e-4, "component {k}: object {:?} target {:?}", object.1, target.1);
        }
    }

    /// A target named by `Object.SetName` replaces the guid argument (`0x00648D80`).
    #[test]
    fn set_transform_to_object_takes_a_named_target() {
        let q = mercs2_core::glam::Quat::from_rotation_y(0.7).to_array();
        let (host, sh) = set_transform_host(q);
        sh.exec(r#"Object.SetName(__guid(500), "set_transform_target")"#, "@named").unwrap();
        let moved: Option<bool> = sh.eval(r#"return Object.SetTransformToObject(__guid(10), "set_transform_target")"#).unwrap();
        assert_eq!(moved, Some(true));
        assert_eq!(set_transform_frame(&host, 10).0, [7.0, 8.0, 9.0], "the named target's position");
    }

    /// A name no object holds replaces the target with 0 (`0x00648D80` finds nothing): nil, and the object does not move.
    #[test]
    fn set_transform_to_object_with_an_unknown_name_is_nil_and_moves_nothing() {
        let (host, sh) = set_transform_host([0.0, 0.0, 0.0, 1.0]);
        let moved: Option<bool> = sh.eval(r#"return Object.SetTransformToObject(__guid(10), "no_such_node")"#).unwrap();
        assert_eq!(moved, None, "nil");
        assert_eq!(set_transform_frame(&host, 10).0, [1.0, 2.0, 3.0], "unmoved");
    }

    /// A name whose bytes are not UTF-8 is still a name that was given: it is not found, so the target is 0 and the
    /// answer is nil, with no error. A guid after it is read at the next index, and the name replaces it.
    #[test]
    fn set_transform_to_object_with_a_name_that_is_not_utf8_is_nil() {
        let (host, sh) = set_transform_host([0.0, 0.0, 0.0, 1.0]);
        for call in [r#"return Object.SetTransformToObject(__guid(10), "\255")"#, r#"return Object.SetTransformToObject(__guid(10), "\255", __guid(500))"#] {
            let moved: Option<bool> = sh.eval(call).unwrap();
            assert_eq!(moved, None, "nil: {call}");
            assert_eq!(set_transform_frame(&host, 10).0, [1.0, 2.0, 3.0], "unmoved: {call}");
        }
    }

    /// `(g, nil, "hp")`: the hardpoint is never read (argument 2 is no guid and no name), so the target is 0 and the
    /// answer is nil.
    #[test]
    fn set_transform_to_object_with_no_argument_2_is_nil() {
        let (host, sh) = set_transform_host([0.0, 0.0, 0.0, 1.0]);
        let moved: Option<bool> = sh.eval(r#"return Object.SetTransformToObject(__guid(10), nil, "hp")"#).unwrap();
        assert_eq!(moved, None, "nil");
        assert_eq!(set_transform_frame(&host, 10).0, [1.0, 2.0, 3.0], "unmoved");
    }

    /// A hardpoint name with a target that has no model instance: the hardpoint is not found, so the target's own
    /// transform is taken and the answer is true.
    #[test]
    fn set_transform_to_object_with_no_model_instance_takes_the_target_transform() {
        let q = mercs2_core::glam::Quat::from_rotation_x(-0.3).to_array();
        let (host, sh) = set_transform_host(q);
        let moved: Option<bool> = sh.eval(r#"return Object.SetTransformToObject(__guid(10), __guid(500), "hp_gun")"#).unwrap();
        assert_eq!(moved, Some(true));
        let target = set_transform_frame(&host, 500);
        assert_eq!(set_transform_frame(&host, 10).0, target.0, "the target's position");
    }

    /// A target with no SceneObject row has no transform: nil, and the object does not move.
    #[test]
    fn set_transform_to_object_with_a_target_that_has_no_row_is_nil() {
        let (host, sh) = set_transform_host([0.0, 0.0, 0.0, 1.0]);
        let moved: Option<bool> = sh.eval("return Object.SetTransformToObject(__guid(10), __guid(501))").unwrap();
        assert_eq!(moved, None, "nil");
        assert_eq!(set_transform_frame(&host, 10).0, [1.0, 2.0, 3.0], "unmoved");
    }

    /// A hardpoint lookup this host cannot make (the target has a model instance, and no streaming world is attached)
    /// is not a missing hardpoint: it answers nil and writes nothing.
    #[test]
    fn set_transform_to_object_with_a_hardpoint_it_cannot_read_writes_nothing() {
        let (host, sh) = set_transform_host([0.0, 0.0, 0.0, 1.0]);
        {
            let guids = host.borrow().guids();
            let mut gm = guids.borrow_mut();
            let instance = gm.new_model_instance(mercs2_core::ModelInstance { model: 0x0BBA_3066, pose: Vec::new(), root_node: 0 });
            gm.set_model_instance(500, instance, || Ok(0)).unwrap();
        }
        let moved: Option<bool> = sh.eval(r#"return Object.SetTransformToObject(__guid(10), __guid(500), "hp_gun")"#).unwrap();
        assert_eq!(moved, None, "nil");
        assert_eq!(set_transform_frame(&host, 10).0, [1.0, 2.0, 3.0], "unmoved");
    }

    /// `Object.SetHealth` and `Object.Revive` write only into a RuntimeHealth row that exists (`0x005CBEE0`, `0x005CE170`): a key
    /// without one gets none made, with or without an entity. Before this, the write made a `Health` of 100 (and a shadow record
    /// of 100/100 for a key with no entity), which the boot's `SaveSingleton` then saved as the hero's max health.
    #[test]
    fn set_health_and_revive_make_no_health_for_a_key_without_one() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let e = world.borrow_mut().spawn((Transform::IDENTITY,));
        host.borrow().bind_entity(0x20, e);
        host.borrow_mut().object_set_health(0x20, 50.0);
        host.borrow_mut().object_revive(0x20, 1.0);
        assert!(world.borrow().get::<&mercs2_core::Health>(e).is_err(), "a live entity with no Health gets none");
        host.borrow_mut().object_set_health(0x21, 50.0);
        host.borrow_mut().object_revive(0x21, 1.0);
        assert!(!host.borrow().object_has_health_record(0x21), "a key with no entity keeps no health record");
    }

    /// `Object.Revive`'s fraction (`0x005CE170`, the second argument as a float, 1.0 when it is not a number) scales the row's
    /// max into its `cur`, clamped to `0..=max`; `Object.SetHealth` clamps the same way (`0x005CBEE0`).
    #[test]
    fn revive_takes_a_fraction_of_max_and_set_health_clamps_to_the_row() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let e = world.borrow_mut().spawn((Transform::IDENTITY, mercs2_core::Health::new(120.0)));
        host.borrow().bind_entity(0x30, e);
        let cur = || world.borrow().get::<&mercs2_core::Health>(e).map(|h| h.cur).unwrap();
        host.borrow_mut().object_set_health(0x30, 0.0);
        host.borrow_mut().object_revive(0x30, 0.5);
        assert_eq!(cur(), 60.0, "half of max");
        host.borrow_mut().object_revive(0x30, 2.0);
        assert_eq!(cur(), 120.0, "clamped to max");
        host.borrow_mut().object_revive(0x30, -1.0);
        assert_eq!(cur(), 0.0, "clamped to 0");
        sh.exec("Object.Revive(__guid(0x30))", "@revive").unwrap();
        assert_eq!(cur(), 120.0, "with no second argument the fraction is 1.0");
        host.borrow_mut().object_set_health(0x30, -5.0);
        assert_eq!(cur(), 0.0, "SetHealth below 0 is 0");
        host.borrow_mut().object_set_health(0x30, 500.0);
        assert_eq!(cur(), 120.0, "SetHealth above max is max");
        host.borrow_mut().object_set_health(0x30, 30.0);
        assert_eq!(cur(), 30.0);
    }

    /// `Vehicle.RestoreHealth` (`0x005E99A0`) calls `FUN_004CF150` (`0x004CF150`): a live RuntimeHealth row gets `cur` = `max`
    /// (`0x004CF16D`–`0x004CF16F`); a key with no Health record gets none made.
    #[test]
    fn vehicle_restore_health_puts_a_damaged_vehicle_at_full_health_and_makes_none_without_a_row() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let mut damaged = mercs2_core::Health::new(300.0);
        damaged.cur = 40.0;
        let veh = world.borrow_mut().spawn((Transform::IDENTITY, damaged));
        host.borrow().bind_entity(0x40, veh);
        let bare = world.borrow_mut().spawn((Transform::IDENTITY,));
        host.borrow().bind_entity(0x41, bare);
        sh.exec("Vehicle.RestoreHealth(__guid(0x40))", "@restore_damaged").unwrap();
        let h = *world.borrow().get::<&mercs2_core::Health>(veh).unwrap();
        assert_eq!(h.cur, 300.0, "a damaged vehicle is at full health");
        assert_eq!(h.max, 300.0, "the max is unchanged");
        sh.exec("Vehicle.RestoreHealth(__guid(0x41))", "@restore_bare").unwrap();
        assert!(world.borrow().get::<&mercs2_core::Health>(bare).is_err(), "a key with no Health gets none");
    }

    /// `Object.SetHealth` (`0x005CBEE0`) with a second argument that `FUN_0059F780` does not read as a number takes the exe's
    /// no-number branch: no health is written and no Lua error is raised.
    #[test]
    fn set_health_with_a_non_number_writes_nothing_and_raises_nothing() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        let mut hurt = mercs2_core::Health::new(120.0);
        hurt.cur = 50.0;
        let e = world.borrow_mut().spawn((Transform::IDENTITY, hurt));
        host.borrow().bind_entity(0x50, e);
        sh.exec("Object.SetHealth(__guid(0x50), nil)", "@sethp_nil").unwrap();
        sh.exec("Object.SetHealth(__guid(0x50), 'low')", "@sethp_str").unwrap();
        let cur = world.borrow().get::<&mercs2_core::Health>(e).map(|h| h.cur).unwrap();
        assert_eq!(cur, 50.0, "a non-number hp writes no health");
    }

    /// `Object.SetHealth(uGuid, Object.GetMaxHealth(uGuid))` (`mrxtaskcontract.lua:75`) on a key with neither a record nor a row:
    /// the nil max is a quiet no-op for SetHealth (`0x005CBEE0`), so the script goes on to its next line.
    #[test]
    fn set_health_to_a_nil_max_health_is_a_quiet_no_op() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        sh.exec("Object.SetHealth(__guid(0x62), Object.GetMaxHealth(__guid(0x62)))", "@mrx_checkpoint").unwrap();
        assert_eq!(host.borrow().object_health(0x62), None, "no record and no row: still nil");
    }

    /// `Object.Kill` (`0x005CDEC0`) on a key with no live entity keeps a shadow health of 0. `Object.Revive` (`0x005CE170`)
    /// then reads the Health row, not the shadow, so the shadow goes: a key with no row answers nil, not the shadow's 0.
    #[test]
    fn revive_after_a_kill_with_no_entity_drops_the_shadow_health() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        sh.exec("Object.Kill(__guid(0x61))", "@kill").unwrap();
        assert_eq!(host.borrow().object_health(0x61), Some(0.0), "killed: the shadow answers 0");
        sh.exec("Object.Revive(__guid(0x61))", "@revive").unwrap();
        assert_eq!(host.borrow().object_health(0x61), None, "revived with no row: nil, the row's answer");
    }

    /// Lua `Object.*Health` and the combat system read/write the SAME `Health` component on a live entity —
    /// no divergence. The old shadow HashMap and the combat `Health` were disjoint; now Lua damage is
    /// visible to combat and vice-versa.
    #[test]
    fn health_binding_shares_the_combat_health_component() {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let world = Rc::new(RefCell::new(World::new()));
        host.borrow_mut().attach_world(world.clone());
        // A combat entity carrying a Health component (as the resolver / streaming would spawn it).
        let e = world.borrow_mut().spawn((Transform::IDENTITY, mercs2_core::Health::new(100.0)));
        let g = host.borrow_mut().mint_runtime_key();
        host.borrow().bind_entity(g, e);

        assert_eq!(host.borrow().object_health(g), Some(100.0));
        // Lua damage writes the SAME component the combat system reads.
        assert!(!host.borrow_mut().object_send_damage(g, 30.0));
        assert_eq!(host.borrow().object_health(g), Some(70.0));
        assert_eq!(world.borrow().get::<&mercs2_core::Health>(e).unwrap().cur, 70.0, "combat sees the Lua damage");
        // Kill via Lua → the record goes to the kill queue (`0x005CDEC0`); the health is the kill handler's to write.
        host.borrow_mut().object_kill(g);
        assert!(host.borrow().object_kill_queued(g));
        assert_eq!(host.borrow().kill_queue().borrow().as_slice(), &[g as u32]);
        assert!(host.borrow().object_is_alive(g), "the handler has not run yet");
    }

    /// The economy round-trips through the profile singleton, in the **signed-i32 domain with no
    /// native caps**.
    ///
    /// There is no native cash or fuel clamp: `economy_cash_fuel_singleton.md` shows the setters store
    /// a raw dword (native ceiling `i32::MAX`), and the limits are **Lua** soft-clamps in `MrxPmc` —
    /// which `mrxpmc.lua:474,538` bypass by calling `Player.AddCash`/`SetCash` directly. A native
    /// clamp would make those bypasses unobservable.
    #[test]
    fn player_economy_round_trips_in_the_i32_domain() {
        let mut h = GameScriptHost::new("vz");
        assert_eq!(h.player().profile.cash, 0);
        h.set_cash(50_000);
        assert_eq!(h.player().profile.cash, 50_000);

        h.player_mut().profile.set_cash(2_000_000_000, false);
        assert_eq!(h.player().profile.cash, 2_000_000_000, "no native 1e9 clamp");

        h.player_mut().profile.set_fuel(500, false);
        assert_eq!(h.player().profile.fuel, 500);
        h.player_mut().profile.set_fuel_capacity(100);
        assert_eq!(h.player().profile.fuel, 500, "capacity does not natively clamp current fuel");
        h.player_mut().profile.set_fuel(150, false);
        assert_eq!(h.player().profile.fuel, 150, "nor does it clamp a later write");
    }

    /// Seeding cash from the save leaves the profile **un-autosaved** — `SetCash` is one of the five
    /// setters that never OR the dirty flag `+0x11`, which gates `autoSave` (`FUN_00614540`).
    /// A shipped bug, reproduced deliberately; the fix is queued in `mercs2_player/DEFERRED.md`.
    #[test]
    fn seeding_cash_does_not_arm_the_autosave() {
        let mut h = GameScriptHost::new("vz");
        h.set_cash(50_000);
        assert!(!h.player().profile.autosave_due(), "the shipped autosave bug, observable");

        // ...whereas a fuel change does dirty it, so the flag itself works.
        h.player_mut().profile.set_fuel(10, false);
        assert!(h.player().profile.autosave_due());
    }

    /// Game-gated: built by the `retail` feature, these read the retail `vz.wad` named by the repo-root
    /// `.mercs2-local.toml` and fail when it is absent.
    #[cfg(feature = "retail")]
    mod retail {
        use super::*;

        type Stream = Rc<RefCell<crate::game_world::StreamingWorld>>;

        /// The retail world over `host`'s registry, attached to `host` for `Pg.Spawn`: the streaming
        /// executor built from the archive, no layer loaded yet, and the layers the `layers_static` block
        /// carries.
        fn retail_world(host: &Rc<RefCell<GameScriptHost>>) -> (Stream, Vec<u32>) {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            host.borrow_mut().set_game_dir(crate::paths::game_dir_from(&path).expect("vz.wad is in a game folder"));
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let templates = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let data = crate::game_world::load_streaming_world_data(
                &path,
                templates,
                &crate::render::LoadProgress::new(8),
            )
            .unwrap_or_else(|e| panic!("{e}"));
            let statics = data.static_block_layers().to_vec();
            // The streamer's records go to the world the host has. A host with none gets one attached here, the world the
            // frame's runtime reads (`frame_rig`), as the game's host has its frame's world (`Mercs2Game::setup`).
            let existing = host.borrow().world.clone();
            let world = match existing {
                Some(world) => world,
                None => {
                    let world = Rc::new(RefCell::new(World::new()));
                    host.borrow_mut().attach_world(world.clone());
                    world
                }
            };
            let sw = Rc::new(RefCell::new(data.into_streaming_world(host.borrow().guids(), Some(world), Rc::new(RefCell::new(0)), crate::scene::WorldScope::new()).1));
            host.borrow_mut().attach_stream(sw.clone());
            (sw, statics)
        }

        /// Load `layers` (static) into `sw`.
        fn load_static_layers(host: &Rc<RefCell<GameScriptHost>>, sw: &Stream, layers: &[u32]) {
            {
                let guids = host.borrow().guids();
                let mut gm = guids.borrow_mut();
                for &l in layers {
                    gm.request_layer(mercs2_core::LayerOp::Load, l, false);
                }
            }
            sw.borrow_mut().apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));
        }

        /// Round 5 (`0x5CDC00` at `0x5CDCED`): `Object.Remove` of a placed key whose nibble (`0x6B2EC0`) is set and whose
        /// bit 4 is clear (`0x6CF4A0` false) does nothing: its row, its position and its state stay, through the frame's
        /// consumer too. The control, a placed key with bit 4 set, is switched off and keeps its row (`0x4F82A0`).
        #[test]
        fn object_remove_of_a_placed_key_without_bit4_does_nothing() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, statics) = retail_world(&host);
            let guids = host.borrow().guids();
            load_static_layers(&host, &sw, &statics);
            // The placed keys of every static layer: a key with nibble set and bit 4 clear is in one of them.
            let keys: Vec<u32> = {
                let gm = guids.borrow();
                statics.iter().filter_map(|&l| gm.layer(l)).flat_map(|r| r.keys.iter().copied()).collect()
            };
            let (plain, flagged) = {
                let s = sw.borrow();
                let plain = keys.iter().copied().find(|&k| s.placed_nibble(k) && !s.placed_bit4(k));
                let flagged = keys.iter().copied().find(|&k| s.placed_nibble(k) && s.placed_bit4(k));
                (plain.expect("the layer has a placed key with nibble set and bit 4 clear"), flagged.expect("the layer has a flagged placed key"))
            };

            // Both awake, so that a switch-off (`0x248AC99` then `0x4F6AB0`, state 0) shows in the state.
            guids.borrow_mut().set_state(plain, 2);
            guids.borrow_mut().set_state(flagged, 2);
            let row = |k: u32| guids.borrow().scene(k).map(|r| (r.pos, guids.borrow().state(k)));
            let (plain_before, flagged_before) = (row(plain), row(flagged));
            assert_eq!(plain_before.map(|r| r.1), Some(Some(2)), "the plain key starts awake");
            host.borrow_mut().object_remove(u64::from(plain));
            sw.borrow_mut().run_placed_removals().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(row(plain), plain_before, "a key with bit 4 clear is not switched off: row and state stay");

            host.borrow_mut().object_remove(u64::from(flagged));
            sw.borrow_mut().run_placed_removals().unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(row(flagged).map(|r| r.0), flagged_before.map(|r| r.0), "a flagged key keeps its row");
            assert_eq!(guids.borrow().state(flagged), Some(0), "switched off: asleep");
        }

        /// Round 7 (`script/fade_out_placed`): `Object.FadeOut(key, 0.5, true)` on a flagged placed key. Its record ends
        /// inside the frames' steps of the fade list (`0x675E50`), the record's delete chain (`0x469269`) asks the placed
        /// nibble and bit 4 and removes the key (`0x6CF4E0`), and the frame's consumer switches it off: asleep, row kept.
        #[test]
        fn a_fade_out_with_the_delete_flag_switches_a_flagged_placed_key_off() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, statics) = retail_world(&host);
            let guids = host.borrow().guids();
            load_static_layers(&host, &sw, &statics);
            let keys: Vec<u32> = {
                let gm = guids.borrow();
                statics.iter().filter_map(|&l| gm.layer(l)).flat_map(|r| r.keys.iter().copied()).collect()
            };
            let flagged = {
                let s = sw.borrow();
                keys.iter().copied().find(|&k| s.placed_nibble(k) && s.placed_bit4(k)).expect("the layer has a flagged placed key")
            };
            guids.borrow_mut().set_state(flagged, 2);
            let pos = guids.borrow().scene(flagged).expect("a SceneObject row").pos;

            host.borrow_mut().object_fade_out(u64::from(flagged), 0.5, true);
            let h = host.borrow();
            let fades = h.fade_list();
            let queue = h.delete_queue();
            let players = h.player();
            for _ in 0..10 {
                let mut render = crate::alpha_anim::RenderFades { guids: &guids, queue: &queue, stream: Some(&*sw), players: &players };
                fades.borrow_mut().step_all(0.125, &mut render);
                sw.borrow_mut().run_placed_removals().unwrap_or_else(|e| panic!("{e}"));
            }
            drop(players);
            drop(queue);
            drop(fades);
            drop(h);

            assert_eq!(guids.borrow().state(flagged), Some(0), "the faded key is switched off: asleep");
            assert_eq!(guids.borrow().scene(flagged).map(|r| r.pos), Some(pos), "with its row and position");
        }

        /// A retail world with the mid-mission player's car (`0x800063D8`), the Speed Boat (`0x80006A22`) and the hero
        /// `"Chris"` spawned by `Pg.Spawn` (each vehicle's seat objects come from its SeatLink loop), the three bound to
        /// the Lua globals `uCar`, `uBoat`, `uHero`.
        fn seat_world() -> (Rc<RefCell<GameScriptHost>>, ScriptHost, Stream, [u32; 3]) {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let sh = ScriptHost::bare().unwrap_or_else(|e| panic!("{e}"));
            sh.register_engine(host.clone()).unwrap_or_else(|e| panic!("{e}"));
            let set_guid = |sh: &ScriptHost, name: &str, g: u64| sh.lua().globals().set(name, mercs2_script::Guid(g)).unwrap_or_else(|e| panic!("{e}"));
            let (sw, _) = retail_world(&host);
            let at = [100.0f32, 0.0, 100.0];
            sw.borrow_mut().step_headless(at).unwrap_or_else(|e| panic!("{e}"));
            let spawn = |what: &str, x: f32| -> u32 {
                let g: mercs2_script::Guid = sh.eval(&format!("return Pg.Spawn({what}, {x}, {}, {})", at[1], at[2])).unwrap_or_else(|e| panic!("{what}: {e}"));
                u32::try_from(g.raw()).unwrap_or_else(|_| panic!("{what}: no entity key"))
            };
            set_guid(&sh, "uCarTemplate", 0x8000_63D8);
            set_guid(&sh, "uBoatTemplate", 0x8000_6A22);
            let keys = [spawn("uCarTemplate", at[0]), spawn("uBoatTemplate", at[0] + 30.0), spawn("\"Chris\"", at[0] + 10.0)];
            for (name, k) in ["uCar", "uBoat", "uHero"].into_iter().zip(keys) {
                set_guid(&sh, name, u64::from(k));
            }
            (host, sh, sw, keys)
        }

        /// `Vehicle.Enter` (`0x5E8060`) finds the car's driver seat object (the finder `0x028ED000`: its own SeatLink rows,
        /// `SeatParameters` bit 0) and seats the hero through the immediate seat `0x539FF0`: the RiderLink row (seat →
        /// hero, record 0, sub-key the hero, `0x534A97`) and the RuntimePhysicalLink row under the car at the seat's
        /// `HardPoint` (`0x534B81`), which `Object.InSeat`, `Vehicle.GetSeatFromRider` and the host's views read back;
        /// `Vehicle.Exit` erases both. The seat changes carry the posts kind 2 and kind 3, then kind 6 and kind 7. Controls: a type
        /// no finder takes (`x`) and a vehicle with no seat answer false and write nothing; exiting a rider who sits in
        /// no seat is false.
        #[test]
        fn enter_and_exit_round_trip_through_the_seat_relations() {
            let (host, sh, sw, [car, _, hero]) = seat_world();
            assert!(sh.eval::<bool>("return Object.InSeat(uHero) == nil").unwrap(), "starts unseated");
            assert!(!sh.eval::<bool>("return Vehicle.Enter(uCar, uHero, \"x\")").unwrap(), "no finder takes 'x'");
            assert!(!sh.eval::<bool>("return Vehicle.Enter(uHero, uCar, \"d\")").unwrap(), "the hero has no seats");
            assert!(sw.borrow_mut().take_seat_changes().is_empty(), "nothing written");
            let seat = sw.borrow().seat_by_type(car, "d").expect("the car's driver seat object");
            assert_eq!(sw.borrow().seat_vehicle(seat), car);
            assert!(sh.eval::<bool>("return Vehicle.Enter(uCar, uHero, \"d\")").unwrap());
            assert_eq!(sh.eval::<String>("return type(Object.InSeat(uHero))").unwrap(), "userdata", "seated");
            assert!(sh.eval::<bool>("return Object.InVehicle(uHero)").unwrap(), "same state");
            assert_eq!(sh.eval::<String>("return Vehicle.GetSeatFromRider(uHero)").unwrap(), "d");
            assert_eq!(host.borrow().riders_of(u64::from(car)), vec![(u64::from(hero), "d".to_string())]);
            assert_eq!(sw.borrow().seat_of_rider(hero), Some(seat), "the RiderLink row");
            assert_eq!(sw.borrow().rider_links().record(seat, hero).map(|r| r.words), Some([0, 0, 0]));
            let hardpoint = sw.borrow().seat_links().record_of(seat).expect("the seat's SeatLink row").hardpoint;
            let links = host.borrow().physical_links();
            assert_eq!(links.borrow().owner_of(hero), Some(car), "the RuntimePhysicalLink row under the car");
            assert_eq!(links.borrow().record_of(hero).map(|r| r.hardpoint), Some(hardpoint));
            assert!(matches!(sw.borrow().riding_of(hero), crate::locomotion::Riding::Seated(Some(_))));
            assert!(sh.eval::<bool>("return Vehicle.Exit(uHero)").unwrap());
            assert!(sh.eval::<bool>("return Object.InSeat(uHero) == nil").unwrap(), "unseated");
            assert!(host.borrow().riders_of(u64::from(car)).is_empty());
            assert_eq!(sw.borrow().seat_of_rider(hero), None, "the RiderLink row is gone");
            assert_eq!(links.borrow().owner_of(hero), None, "the RuntimePhysicalLink row is gone");
            assert_eq!(sw.borrow().riding_of(hero), crate::locomotion::Riding::OnFoot);
            assert!(!sh.eval::<bool>("return Vehicle.Exit(uHero)").unwrap(), "not seated");
            let changes = sw.borrow_mut().take_seat_changes();
            let shape: Vec<(Option<u32>, Option<u32>, Vec<u32>)> = changes.iter().map(|c| (c.from, c.to, c.posts.iter().map(|e| e.kind).collect())).collect();
            assert_eq!(shape, vec![(None, Some(seat), vec![2, 3]), (Some(seat), None, vec![6, 7])]);
            assert!(changes.iter().flat_map(|c| &c.posts).all(|e| e.object == hero && e.seat == seat), "each post names the hero and the seat");
            assert!(sw.borrow_mut().take_seat_changes().is_empty());
        }

        /// `Object.SetTransformToObject`'s found hardpoint (`0x006886A0`) on the retail car: the hero takes the car's seat
        /// hardpoint's matrix, its row 3 the position and `0x8231D0` the rotation, as [`StreamingWorld::instance_hardpoint`]
        /// answers it. The hardpoint is the seat's SeatLink hash, a node of the car's model; the trait is called with that
        /// hash (a Lua call names it by string, and no string of that hash is known here).
        #[test]
        fn set_transform_to_object_takes_a_found_hardpoint_of_the_retail_car() {
            use crate::game_world::HardpointLookup;
            let (host, _sh, sw, [car, _, hero]) = seat_world();
            let seat = sw.borrow().seat_by_type(car, "d").expect("the car's driver seat object");
            let hardpoint = sw.borrow().seat_links().record_of(seat).expect("the seat's SeatLink row").hardpoint;
            let want = sw
                .borrow_mut()
                .instance_hardpoint(HardpointLookup::FindTransforms, car, hardpoint)
                .unwrap_or_else(|e| panic!("{e}"))
                .expect("the seat's hardpoint is a node of the car's model");
            let moved = host.borrow_mut().object_set_transform_to_object(u64::from(hero), u64::from(car), hardpoint);
            assert!(moved, "a found hardpoint returns true");
            let (pos, quat) = host.borrow().guids().borrow().scene_frame(hero).expect("the hero's SceneObject row");
            assert_eq!(pos, [want[12], want[13], want[14]], "row 3 is the position");
            let q = mercs2_core::d3dx::matrix_to_quaternion(&want);
            let stored = mercs2_core::hibernation::scene_object_rotation(mercs2_core::hibernation::scene_object_quat(q));
            for k in 0..4 {
                assert!((quat[k] - stored[k]).abs() < 1e-3, "component {k}: row {quat:?}, matrix {stored:?}");
            }
        }

        /// The front-light handler's inputs from the world (`StreamingWorld::front_lamp_events`): the hero's enter posts kind 3
        /// on the car's `d` seat, and the rule gets the car's key, that seat as the driver and its template's row bits;
        /// the leave's kind 6 gives part 0 off. Controls: a seat no SeatLink row names is dropped; the flags the rule
        /// gets carry the front-row bit, so the car has LightFront rows.
        #[test]
        fn the_front_lamp_handler_reads_the_cars_seat_and_rows() {
            use crate::vehicle::lamps::{front_lamp_rule, BIT_FRONT_ROWS, BIT_LAMP_ROWS};
            let (_host, sh, sw, [car, _, _hero]) = seat_world();
            assert!(sh.eval::<bool>("return Vehicle.Enter(uCar, uHero, \"d\")").unwrap());
            assert!(sh.eval::<bool>("return Vehicle.Exit(uHero)").unwrap());
            let seat = sw.borrow().seat_by_type(car, "d").expect("the car's driver seat object");
            let events: Vec<crate::subscriber_queue::LinkEvent> =
                sw.borrow_mut().take_seat_changes().iter().flat_map(|c| c.posts.clone()).collect();
            let mut flags = std::collections::HashMap::<u32, u8>::new();
            let mut seen = Vec::new();
            let sent = sw.borrow_mut().front_lamp_events(&events, |key, msg, driver, rows| {
                seen.push((key, driver, rows));
                let f = flags.entry(key).or_insert(0);
                *f |= rows;
                front_lamp_rule(msg, driver, f).into_iter().map(|(p, on)| (key, p, on)).collect()
            });
            assert_eq!(sent, vec![(car, 3, true), (car, 0, false)], "kind 3 lights part 3, kind 6 puts every lamp part out");
            assert!(seen.iter().all(|&(k, d, r)| k == car && d == seat && r & BIT_FRONT_ROWS != 0 && r & BIT_LAMP_ROWS != 0), "{seen:?}");
            assert_eq!(seen.len(), 4, "the posts are kinds 2, 3, 6 and 7: each reaches the rule, which acts on two");
            let stray = crate::subscriber_queue::LinkEvent { kind: 3, seat: 0x4000_FFF1, ..Default::default() };
            assert!(sw.borrow_mut().front_lamp_events(&[stray], |_, _, _, _| panic!("no vehicle")).is_empty());
        }

        /// `Object.GetHibernationDistance` (`0x005CF420`) answers the `Distance` of the template's HibernationControl row.
        /// `Supply Drop (GL)` (`vzacon001.lua:318`, the cargo `MrxCopterDrop.Create` spawns) has `Distance` 400: its
        /// `we-template` record reads `3CA00190 1400`, and the schema's `Distance` is the U16 at +0x00 (bytes `90 01`). The
        /// car `0x800063D8` and boat `0x80006A22` rows are 250 (`3CA000FA 1400`). `terrain` `0x8000232D` has no row
        /// (`we-template`, no HibernationControl line), so it takes the default `DAT_00DFDB5C` = -1.0. A spawned car takes
        /// its template's row through the climb, which is INFERRED (the shape of `CarSeatLinks::seat_parameters`'s
        /// doc, havok.rs ~4307: own row, else the template's, `0x6654B0` then `0x64A090`). No argument, nil, or a number
        /// answers nil: `0x59FF50` takes only the tags 2 and 7.
        #[test]
        fn hibernation_distance_is_the_template_row_distance() {
            let (_host, sh, _sw, _) = seat_world();
            sh.lua().globals().set("uTerrainTemplate", mercs2_script::Guid(0x8000_232D)).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(sh.eval::<Option<f32>>("return Object.GetHibernationDistance(Pg.GetGuidByName('Supply Drop (GL)'))").unwrap(), Some(400.0));
            assert_eq!(sh.eval::<Option<f32>>("return Object.GetHibernationDistance(uCarTemplate)").unwrap(), Some(250.0));
            assert_eq!(sh.eval::<Option<f32>>("return Object.GetHibernationDistance(uCar)").unwrap(), Some(250.0), "a spawned car takes its template's row");
            assert_eq!(sh.eval::<Option<f32>>("return Object.GetHibernationDistance(uTerrainTemplate)").unwrap(), Some(-1.0), "a template with no row takes the default");
            assert_eq!(sh.eval::<Option<f32>>("return Object.GetHibernationDistance()").unwrap(), None, "no argument is nil");
            assert_eq!(sh.eval::<Option<f32>>("return Object.GetHibernationDistance(nil)").unwrap(), None, "nil is nil");
            assert_eq!(sh.eval::<Option<f32>>("return Object.GetHibernationDistance(0x80009AE9)").unwrap(), None, "a number is nil");
        }

        /// `Vehicle.GetDriver` (`0x5E7030`) answers the driver of the vehicle's driver seat (`0x5362E0`): nil while the
        /// seat is empty, the hero once `Vehicle.Enter` seats him, nil again after `Vehicle.Exit`; the boat has no driver.
        #[test]
        fn get_driver_answers_the_seated_driver() {
            let (_host, sh, _sw, [_, _, hero]) = seat_world();
            let driver = |veh: &str| sh.eval::<mercs2_script::Guid>(&format!("return Vehicle.GetDriver({veh})")).unwrap().raw();
            assert_eq!(driver("uCar"), 0, "an empty driver seat is nil");
            assert_eq!(driver("uBoat"), 0, "a boat with no driver is nil");
            assert_eq!(driver("nil"), 0, "no vehicle is nil");
            assert!(sh.eval::<bool>("return Vehicle.Enter(uCar, uHero, \"d\")").unwrap());
            assert_eq!(driver("uCar"), u64::from(hero), "the seated hero is the driver");
            assert_eq!(driver("uBoat"), 0);
            assert!(sh.eval::<bool>("return Vehicle.Exit(uHero)").unwrap());
            assert_eq!(driver("uCar"), 0, "the driver seat is empty again");
        }

        /// A rider moved to another vehicle leaves its seat first (the immediate seat's exit `0x53A13F`): the exit event
        /// for the car before the enter into the boat's passenger seat (`p`, the finder walking the boat's own seats:
        /// the front-left seat, word `0x120`), and the rider in one seat at a time.
        #[test]
        fn moving_seats_emits_the_exit_first() {
            let (host, sh, sw, [car, boat, hero]) = seat_world();
            assert!(sh.eval::<bool>("return Vehicle.Enter(uCar, uHero, \"d\")").unwrap());
            assert!(sh.eval::<bool>("return Vehicle.Enter(uBoat, uHero, \"p\")").unwrap());
            let evs = host.borrow_mut().take_pending_seat_events();
            let shape: Vec<(u64, &str)> = evs.iter().map(|(_, v, _, a)| (*v, *a)).collect();
            assert_eq!(shape, vec![(u64::from(car), "e"), (u64::from(car), "x"), (u64::from(boat), "e")], "enter car, then LEAVE car, then enter boat");
            assert_eq!(host.borrow().riders_of(u64::from(car)), vec![], "no longer in the car");
            assert_eq!(host.borrow().riders_of(u64::from(boat)), vec![(u64::from(hero), "p".to_string())]);
            let passenger = sw.borrow().seat_by_type(boat, "p").expect("the boat's passenger seat");
            assert_eq!(sw.borrow().seat_flags(passenger).map(|f| f.word), Some(0x120));
            let kinds: Vec<Vec<u32>> = sw.borrow_mut().take_seat_changes().iter().map(|c| c.posts.iter().map(|e| e.kind).collect()).collect();
            assert_eq!(kinds, vec![vec![2, 3], vec![6, 7], vec![2, 3]]);
        }

        /// The RiderLink add listener `0x538DB0` (the second of the chain, after `0x5182C0`): a rider asleep when its row
        /// goes in under a waking seat (state 1, `+0x18 & 0x3000` not 0) is woken (`0x538DF3`: `FUN_004F8DA0(rider, 0, 1,
        /// 1)`). Set up so that no other listener wakes it: the car (the seat's SeatLink owner, the RuntimePhysicalLink
        /// row's owner and the link root) asleep, so the RuntimePhysicalLink listener's `== 2` rule (`0x4FD510`) and the
        /// grid listener `0x5182C0` (an asleep root) take nothing. Control: the same under an asleep seat leaves the rider
        /// asleep. (A spawned vehicle is awake and its seat objects with it: the port's activation walks the
        /// RuntimePhysicalLink, RuntimeEntranceLink, SeatLink and RiderLink children, `Activator::link_children`.)
        #[test]
        fn a_rider_seated_in_a_waking_seat_wakes() {
            let (host, sh, sw, [car, _, hero]) = seat_world();
            let guids = host.borrow().guids();
            let state = |k: u32| guids.borrow().state(k);
            let seat = sw.borrow().seat_by_type(car, "d").expect("the car's driver seat");
            assert_eq!((state(seat), state(car)), (Some(2), Some(2)), "an awake car with its seat awake: the car's activation walks its SeatLink child");
            guids.borrow_mut().set_state(car, 0);
            guids.borrow_mut().set_state(seat, 0);
            guids.borrow_mut().set_state(hero, 0);
            assert!(sh.eval::<bool>("return Vehicle.Enter(uCar, uHero, \"d\")").unwrap());
            assert_eq!(state(hero), Some(0), "an asleep seat wakes nobody");
            assert!(sh.eval::<bool>("return Vehicle.Exit(uHero)").unwrap());
            guids.borrow_mut().set_state(seat, 1);
            assert!(sh.eval::<bool>("return Vehicle.Enter(uCar, uHero, \"d\")").unwrap());
            assert_ne!(state(hero), Some(0), "the waking seat's new rider wakes");
        }

        /// Run the boot flow against `sw`: the scripts' layer requests are performed between pumps, and
        /// once the hero exists the world steps (headless) around it, so its surroundings activate.
        fn boot(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>, sw: &Stream, character: &str) {
            boot_as(sh, host, sw, character, CORPUS_VZ_MASTER_SCRIPT)
        }

        /// The script host the game runs, over the scripts `vz.wad` ships ([`level_script_host`], no
        /// auto-stub layer), and the level's name, which the master script loads as.
        fn shipped_scripts(host: &Rc<RefCell<GameScriptHost>>) -> (ScriptHost, String) {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let assets = crate::asset::AssetSource::open(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let level = host.borrow().get_level_name();
            (level_script_host(host.clone(), assets).unwrap_or_else(|e| panic!("{e}")), level)
        }

        /// [`boot`], with the module the master script loads as.
        fn boot_as(sh: &ScriptHost, host: &Rc<RefCell<GameScriptHost>>, sw: &Stream, character: &str, master: &str) {
            // The size the retail captures were taken at (`Mercs2.ini` `[Render]` 1600x900).
            host.borrow_mut().set_display([1600, 900]).unwrap();
            run_boot_flow(sh, host, character, master, &mut || {
                // The physics listener's SetTransforms (`0x434EA0`): no Havok world here, so no key
                // has a physics actor for `0x432740` to find, and each write pushes nothing.
                host.borrow().guids().borrow_mut().take_transform_writes();
                let viewer = host.borrow().hero_position();
                let mut sw = sw.borrow_mut();
                match viewer {
                    Some(v) => sw.step_headless(v),
                    None => sw.apply_layer_ops(),
                }
                .unwrap_or_else(|e| panic!("[stream] {e}"));
                sw.settled()
            });
        }

        /// The full base-game spawn chain, host-side: `Pg.GetGuidByName(marker)` → `Object.GetPosition(guid)`
        /// → `Pg.Spawn(hero, x,y,z)` — exactly what `MrxPlayer.CreatePlayerCharacter` runs. The marker is a
        /// LIVE entity in the World + guidmap (the loader entity-izes named markers the same way), so the name
        /// resolves to a real entity and the position comes from its `Transform`. No shadow table, no const.
        /// `Pg.Spawn` takes a template the world knows and a streaming world to spawn it into, which is why
        /// this runs on retail data.
        #[test]
        fn boot_spawn_chain_resolves_marker_to_hero_spawn() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            // Attach a live World and place the spawn-location marker as a real entity.
            let world = Rc::new(RefCell::new(World::new()));
            host.borrow_mut().attach_world(world.clone());
            let (_sw, _statics) = retail_world(&host);
            place_named(&host, &world, 0x000C_0001, "PmcCon001_Start1", [10.0, 20.0, 30.0]);
            host.borrow_mut().set_boot_context("chris");
            let sh = resident_script_host(host.clone()).expect("resident host");

            // The CreatePlayerCharacter chain (name → guid → live position → Pg.Spawn(hero)).
            let hero: mercs2_script::Guid = sh
                .eval(
                    "local g = Pg.GetGuidByName('PmcCon001_Start1')\n\
                     local x, y, z = Object.GetPosition(g)\n\
                     return Pg.Spawn('chris', x, y, z, 0, false, false, false)",
                )
                .unwrap();
            assert_eq!(
                host.borrow_mut().object_get_position(hero.raw()),
                [10.0, 20.0, 30.0],
                "the hero must spawn at the marker the name resolved to — from the LIVE guidmap, no const"
            );
        }

        /// The real `MrxTransit` boot path, end to end, against the REAL retail landing-zone data: `Reset()`
        /// builds `_tLandingZones` from `Pg.GetAllLandingZones(1)`/`(2)`, and `SaveSingleton()` returns a
        /// table instead of raising.
        ///
        /// This is the regression that pins the whole path: `mrxtransit.lua:367` iterates `_tLandingZones`
        /// with **none** of the `if not _tLandingZones` guards its siblings at `:138`/`:151` carry, so an
        /// empty `Pg.GetAllLandingZones` is a hard `bad argument #1 to 'for iterator'`. Retail never trips it
        /// because the world always has pads; the pads arrive with the static layers' `LandingZone` rows.
        #[test]
        fn mrxtransit_resets_and_saves_against_real_landing_zones() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            host.borrow_mut().set_display([1600, 900]).unwrap();
            let (sw, statics) = retail_world(&host);
            load_static_layers(&host, &sw, &statics);
            assert!(!host.borrow().landing_zones(1).is_empty(), "the static layers must carry landing pads");

            let sh = resident_script_host(host.clone())
                .expect("the resident script host starts over the vendored Lua corpus");

            // Reset() bails early unless `Pg.GetAllLandingZones(1)` comes back non-empty (`:330-332`).
            sh.load_module("MrxTransit").expect("MrxTransit loads");
            sh.exec(r#"_MODULES.mrxtransit.Reset()"#, "@transit").expect("MrxTransit.Reset runs");
            assert!(
                sh.eval::<bool>("return _MODULES.mrxtransit.IsSystemInitialized()").unwrap(),
                "Reset must have built _tLandingZones (it returns early on an empty zone list)"
            );

            // The crash site. Count the numeric keys: they are the landing-zone numbers, straight from the
            // iteration key of the list the binding returned.
            let zones: Vec<u32> = sh
                .eval(
                    "local t = _MODULES.mrxtransit.SaveSingleton()\n\
                     local out = {}\n\
                     for k, v in pairs(t) do if type(k) == 'number' then out[#out+1] = k end end\n\
                     table.sort(out)\n\
                     return out",
                )
                .expect("MrxTransit.SaveSingleton must not raise once the world has landing zones");
            assert_eq!(
                zones,
                vec![1, 2, 3, 4, 5, 6, 7, 8, 12, 15, 16, 17, 18, 20, 21, 22, 23, 24, 25, 27, 28, 29, 30],
                "the save table must be keyed by absolute zone number, sparse, exactly as authored"
            );

            // `uLocation1`/`uLocation2` are the two player slots' pads — distinct objects, both addressable
            // as ordinary world objects (`Object.GetPosition`, `mrxtransit.lua:104`).
            let (d1, d2): (f32, f32) = sh
                .eval(
                    "local a = Pg.GetAllLandingZones(1)\n\
                     local b = Pg.GetAllLandingZones(2)\n\
                     local x1, y1, z1 = Object.GetPosition(a[1])\n\
                     local x2, y2, z2 = Object.GetPosition(b[1])\n\
                     return math.abs(x1 - x2) + math.abs(z1 - z2), math.abs(x1) + math.abs(z1)",
                )
                .unwrap();
            assert!(d1 > 0.0, "a zone's two player pads are distinct positions");
            assert!(d2 > 0.0, "the pads report their authored world position, not the origin");
        }

        /// `mrxbunkerbuster.lua:31` (`:21` in the decompile) hands `Pg.GetGuidByName` its inherited
        /// `uDeliveryVehicle`, the Mig27 template's key, where every sibling hands it the name. Retail
        /// probes the name index with that key (`0x5D3220`) and misses, so the instance's own field stays
        /// nil and every later read falls through its metatable to the handle it passed in.
        #[test]
        fn bunker_buster_create_keeps_the_inherited_delivery_vehicle() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            host.borrow_mut().set_display([1600, 900]).unwrap();
            let (_sw, _) = retail_world(&host);
            let sh = resident_script_host(host.clone())
                .expect("the resident script host starts over the vendored Lua corpus");

            let key = host.borrow_mut().guid_by_name("Support Vehicle (Mig27)");
            assert_eq!(key, 0x8000_9AD2, "the Mig27 template's key");

            sh.load_module("MrxBunkerBuster").expect("MrxBunkerBuster loads");
            let (own_is_nil, inherited): (bool, bool) = sh
                .eval(
                    "local o = _MODULES.mrxbunkerbuster:Create()\n\
                     return rawget(o, 'uDeliveryVehicle') == nil,\n\
                     o.uDeliveryVehicle == Pg.GetGuidByName('Support Vehicle (Mig27)')",
                )
                .unwrap();
            assert!(own_is_nil, "the handle is not a name hash, so the probe pushes nil");
            assert!(inherited, "the instance reads the Mig27 through its metatable");
        }

        /// The boot flow against the retail world: every layer the scripts request (`vz_base` through
        /// `LevelBootstrap`, the static list, the opening contract's dynamic layers) is loaded from the
        /// archive, and the world around the hero activates.
        /// `Event.Boundary` on the retail beach, through the Lua binding and the world's own feed. After the
        /// populated-world boot, the region `region_vza_beach` is registered as `_PlayerDeliveryCreate` does
        /// (`mrxtaskobjectivedeliver.lua:351-375`): `Event.Create(Event.Boundary, {uGuid, region, "enter", bStop}, cb)`
        /// with the any-character sentinel as the subject. The hero is stepped around the beach by the same
        /// per-frame steps the boot uses, then `Event.__pump` runs the category-7 walk. Outside: no callback. Moved
        /// to the region's centre: exactly one `enter`, and no second one while the hero stays inside (one-shot).
        #[test]
        fn boundary_beach_region_fires_once_on_entry() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);
            let (sh, level) = shipped_scripts(&host);
            host.borrow_mut().set_boot_context("chris");
            boot_as(&sh, &host, &sw, "chris", &level);

            assert!(
                sh.eval::<bool>("return Pg.GetGuidByName(\"region_vza_beach\") ~= nil").unwrap(),
                "the beach region must be named in the world"
            );
            sh.eval::<bool>(
                "BoundaryFires = {}; \
                 Event.Create(Event.Boundary, {Player.GetAnyCharacter(), Pg.GetGuidByName(\"region_vza_beach\"), \"enter\", false}, \
                 function(uSubject, uRegion, sState) table.insert(BoundaryFires, sState) end, {}); \
                 return true",
            )
            .unwrap();
            let fires = |sh: &ScriptHost| sh.eval::<i64>("return #BoundaryFires").unwrap();

            let rig = frame_rig(&host, &sw);
            let frame = |sh: &ScriptHost| tick_frame(&host, &sw, sh, &rig);
            let place = |sh: &ScriptHost, x: f32, z: f32| {
                sh.eval::<bool>(&format!("Object.SetPosition(Player.GetAnyCharacter(), {x:?}, -31.254549, {z:?}); return true")).unwrap();
            };

            // The boot seats the heroes in the starting boat, and the streaming viewer is the seat's vehicle
            // (`hero_position`): the hero walks out first, as the game does.
            assert!(sh.eval::<bool>("return Vehicle.Exit(Player.GetPrimaryCharacter())").unwrap(), "the hero leaves the boat");
            // Outside: 400 m east of the region's centre (-1470.06, 2678.8455).
            place(&sh, -1070.06, 2678.8455);
            for _ in 0..5 {
                frame(&sh);
            }
            assert_eq!(fires(&sh), 0, "outside the region nothing fires");

            // Inside: the centre. The first frame runs the containment; the enter fires on the next tick (the exe's
            // early path, `handoff/parity/ws-events3/map_events3.md`), and the one-shot is removed after it.
            place(&sh, -1470.06, 2678.8455);
            for _ in 0..5 {
                frame(&sh);
            }
            assert_eq!(fires(&sh), 1, "entering the region fires exactly one enter");
            assert_eq!(sh.eval::<String>("return BoundaryFires[1]").unwrap(), "enter", "the handler's state");
        }

        /// The mission's own objective on the retail beach: boot, the hero leaves the boat, walks to `approach_x`
        /// (metres, Z held at the beach centre's), and stays there for 60 frames. With `step_onto_beach`, the hero
        /// then steps onto the beach centre for 10 more frames. Returns whether `VZA001: Go to the Beach` completed
        /// (its `ObjectiveMessage` `cpl`, `CompletePart` → `Complete`).
        fn beach_objective_walk(approach_x: f32, step_onto_beach: bool) -> bool {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);
            let (sh, level) = shipped_scripts(&host);
            host.borrow_mut().set_boot_context("chris");
            boot_as(&sh, &host, &sw, "chris", &level);

            let region = host.borrow_mut().guid_by_name("region_vza_beach") as u32;
            assert!(
                host.borrow().net_events.iter().any(|(v, _)| v == "SendEvent_AddPdaObjective"),
                "VZA001 is posted to the PDA by the boot (the objective's GetToBeach ran)"
            );
            assert!(sh.eval::<bool>("return Vehicle.Exit(Player.GetPrimaryCharacter())").unwrap(), "the hero leaves the boat");

            let rig = frame_rig(&host, &sw);
            let frame = |sh: &ScriptHost| tick_frame(&host, &sw, sh, &rig);
            let place = |sh: &ScriptHost, x: f32, z: f32| {
                sh.eval::<bool>(&format!("Object.SetPosition(Player.GetAnyCharacter(), {x:?}, -31.254549, {z:?}); return true")).unwrap();
            };
            let done = || host.borrow().net_events.iter().any(|(v, a)| v == "SendEvent_ObjectiveMessage" && a.iter().any(|s| s == "cpl"));
            let report = |label: &str| {
                let h = host.borrow();
                let state = h.guids().borrow().state(region);
                let placed = sw.borrow().line_region_of(region).map(|s| s.placed);
                let roster = h.player_world_ref().and_then(|w| w.roster.get(0).map(|p| (p.character, p.is_joined())));
                println!(
                    "[beach1] {label}: hero {:?} region state {state:?} shape placed {placed:?} roster0 {roster:?} objective done {}",
                    h.hero_position(),
                    done()
                );
            };

            let beach_z = 2678.8455;
            place(&sh, approach_x, beach_z);
            for _ in 0..60 {
                frame(&sh);
            }
            report("approach");
            if step_onto_beach {
                place(&sh, -1470.06, beach_z);
                for _ in 0..10 {
                    frame(&sh);
                }
                report("beach centre");
            }
            done()
        }

        /// The mission's own objective completes when the hero walks from 300 m out (inside the region's 408 m grid
        /// wake, `HibernationControl` distance 340) onto the beach. See [`beach_objective_walk`].
        #[test]
        fn beach_objective_completes_on_landing() {
            assert!(beach_objective_walk(-1770.06, true), "VZA001 must complete when the hero lands on the beach");
        }

        /// Negative control: the hero kept 600 m out (beyond the wake) never enters the region, so the objective stays open.
        #[test]
        fn beach_objective_stays_open_while_the_hero_is_600_m_out() {
            assert!(!beach_objective_walk(-2070.06, false), "no completion without reaching the beach");
        }

        /// The harness's game runtime: the engine's [`crate::runtime::GameRuntime`] (the game's own per-frame type), the
        /// gameplay camera the game drives over it (`Mercs2Game::human_camera`, created at yaw 0 and down 0.12, from
        /// `tp_yaw` 0 and `tp_pitch` -0.12, `world.rs`), and the ECS world the streamer and the host share. `unported` is the
        /// drain's one-time log of the unported listeners.
        struct FrameRig {
            rt: crate::runtime::GameRuntime,
            camera: crate::human_camera::HumanCamera,
            world: Rc<RefCell<World>>,
            unported: std::collections::BTreeSet<u32>,
        }

        /// The rig for `host` over the streamer `sw`, with the level data the game hands its runtime (`load_from_wad` loads
        /// it, `Mercs2Game::realize` sets it, `world.rs`): the materialparam and weapon template tables, the watermap onto the
        /// runtime's water, and the fire path's streamer and the host's game random state (`set_fire_reads`). The world is
        /// the one [`retail_world`] attached.
        fn frame_rig(host: &Rc<RefCell<GameScriptHost>>, sw: &Stream) -> RefCell<FrameRig> {
            let world = host.borrow().world.clone().unwrap_or_else(|| panic!("frame_rig: the host has no world; retail_world attaches one"));
            let mut rt = crate::runtime::GameRuntime::new(host.borrow().audio(), host.borrow().ai_world(), host.borrow().population_world(), host.borrow().guids());
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::open(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            rt.gameplay.set_material_params(assets.load_material_params().unwrap_or_else(|e| panic!("{e}")));
            rt.gameplay.set_weapon_templates(assets.load_weapon_templates().unwrap_or_else(|e| panic!("{e}")));
            if let Some(wm) = assets.load_watermap().unwrap_or_else(|e| panic!("{e}")) {
                rt.water.set_watermap(wm);
            }
            let rng = host.borrow().game_rng();
            rt.gameplay.set_fire_reads(Some(sw.clone()), rng);
            RefCell::new(FrameRig { rt, camera: crate::human_camera::HumanCamera::new(0.0, 0.12), world, unported: std::collections::BTreeSet::new() })
        }

        /// Publishes owner 0's pose for the frame (`set_camera_pose`, the game's `frame_update`, `world.rs`): on foot, the
        /// human camera over the runtime's Havok world follows the hero, and its camera-to-world is the pose. Seated, the
        /// game's car camera would publish instead; that camera is not driven here, so no pose is published and
        /// `Pg.SpawnFromCamera` answers nil.
        fn publish_gameplay_pose(host: &Rc<RefCell<GameScriptHost>>, rt: &mut crate::runtime::GameRuntime, camera: &mut crate::human_camera::HumanCamera, dt: f32) {
            let on_foot = host.borrow().hero_seat().is_none();
            let pose = match host.borrow().local_character() {
                Some(hero) if on_foot => {
                    let hero = u32::try_from(hero).expect("a character's key is 32 bits");
                    let position = host.borrow().hero_position().expect("the hero on foot has a position");
                    let target = crate::human_camera::HumanCameraTarget { position: mercs2_core::glam::Vec3::from_array(position), crouched_capsule: false, crouched_posture: false };
                    let view = rt.follow_hero(camera, &target, hero, dt);
                    Some(crate::projection::CameraPose::of_view(view.matrix()))
                }
                _ => None,
            };
            host.borrow_mut().set_camera_pose(0, pose).unwrap_or_else(|e| panic!("[camera] {e}"));
        }

        /// One driven frame, as the game runs one (`Mercs2Game`'s `update` then `master_update`, in the app loop's order,
        /// `app.rs`): the gameplay camera's pose is published first; then the streaming world steps around the hero (or only
        /// applies its layer ops when there is no hero), its deltas go into the runtime (the collision, the Havok bodies, the
        /// human activations), the runtime steps ([`crate::runtime::GameRuntime::step_gameplay`]); and the game's per-tick
        /// script update runs ([`pump_resident`]: the script queue and `dynamic_import`s, the layer poll, the event pump, the
        /// callbacks) with the frame's ground lent to it ([`GameScriptHost::lend_ground`]), at the boot flow's frame step.
        ///
        /// Not driven here: the presented spawn path (`StreamingWorld::step`'s `spawn_visual` puts the bodies and the terrain
        /// field in; the headless stand-in for the bodies is [`StreamingWorld::physics_headless`]), the on-foot controller's
        /// locomotion (the walker teleports the hero), the seated car camera, and the input and the fire mapper.
        fn tick_frame(host: &Rc<RefCell<GameScriptHost>>, sw: &Stream, sh: &ScriptHost, rig: &RefCell<FrameRig>) {
            let mut rig = rig.borrow_mut();
            let FrameRig { rt, camera, world, unported } = &mut *rig;
            let dt = BootFlow::FRAME_DT;
            publish_gameplay_pose(host, rt, camera, dt);
            let viewer = host.borrow().hero_position();
            match viewer {
                Some(v) => sw.borrow_mut().step_headless(v),
                None => sw.borrow_mut().apply_layer_ops(),
            }
            .unwrap_or_else(|e| panic!("[stream] {e}"));
            sw.borrow_mut().physics_headless().unwrap_or_else(|e| panic!("[stream] {e}"));
            let collision = sw.borrow_mut().take_collision_ops();
            rt.apply_collision_ops(&collision);
            rt.apply_havok_ops(sw.borrow_mut().take_havok_ops()).unwrap_or_else(|e| panic!("[havok] {e}"));
            let humans = sw.borrow_mut().take_human_ops();
            let guids = host.borrow().guids();
            rt.drain_human_ops(host, &guids, world, sw, humans, unported);
            rt.step_gameplay(world, host, Some(&**sw), &guids, dt);
            let ground = LentGround { havok_game: &rt.havok_game, havok: &rt.havok, water: &rt.water };
            GameScriptHost::lend_ground(host, &ground, || pump_resident(sh, host, dt));
        }

        /// Game frames one objective may run before it is called not completed (20 s at 30 Hz).
        const WALK_OBJECTIVE_FRAMES: u32 = 600;
        /// Frames the walk waits for the next objective to become active (30 s at 30 Hz).
        const WALK_APPEAR_FRAMES: u32 = 900;
        /// Frames the walk ticks at a region's position for its LineRegion to be placed (10 s at 30 Hz).
        const WALK_PLACE_FRAMES: u32 = 300;
        /// The regression floor: the objectives that must complete today. Raised as more complete.
        const WALK_FLOOR: [&str; 1] = ["VZA001: Go to the Beach"];
        /// The objective kind the walker drives (`MrxTaskObjectiveDeliver`'s module name, from the objective's own config).
        const WALK_DELIVER_KIND: &str = "MrxTaskObjectiveDeliver";

        /// Installed after boot: `MrxTutorialManager.ShowMessage` (the module exists once the mission's scripts have
        /// loaded) is wrapped to record each message; the wrapper calls the game's own function.
        const WALK_TUTORIAL_LUA: &str = r#"
do
  local tTutorial = _MODULES.mrxtutorialmanager
  local fTutorial = tTutorial.ShowMessage
  tTutorial.ShowMessage = function(sMessage, ...)
    table.insert(__WALK_TUT, sMessage)
    return fTutorial(sMessage, ...)
  end
end
"#;

        /// Installed before boot, so the boot's own cues are recorded. `VO.Cue` is wrapped to record each cue it accepts;
        /// the wrapper calls the game's own function, which still runs. `__walk_collect` lists the active objectives
        /// under the task tree (the mission tree root `MrxCheatBootstrap` keeps, which the master script sets from
        /// `_oMasterStub`, `xQ!L.lua:839`); an objective is a task whose module has `GetDisplayDescription`
        /// (`MrxTaskObjective`).
        const WALK_LUA: &str = r#"
__WALK_VO = {}
__WALK_TUT = {}
do
  local fVo = VO.Cue
  VO.Cue = function(uSpeaker, sCue, ...)
    local bAccepted = fVo(uSpeaker, sCue, ...)
    if bAccepted then table.insert(__WALK_VO, sCue) end
    return bAccepted
  end
end
function __walk_root()
  return _MODULES.mrxcheatbootstrap._oCurrTask
end
function __walk_collect(oNode, tOut)
  for _, oChild in pairs(oNode:GetChildren()) do
    if oChild:IsActive() and oChild.GetDisplayDescription ~= nil then
      table.insert(tOut, oChild)
    end
    __walk_collect(oChild, tOut)
  end
  return tOut
end
function __walk_target(oObjective)
  local t = oObjective:GetConfig().vTgtInclude
  if type(t) == "table" then t = t[1] end
  return t
end
function __walk_drain()
  local s = table.concat(__WALK_VO, "\t") .. "\n" .. table.concat(__WALK_TUT, "\t")
  __WALK_VO = {}
  __WALK_TUT = {}
  return s
end
"#;

        /// One row of the walkthrough report.
        struct WalkRow {
            index: usize,
            name: String,
            kind: String,
            target: String,
            destination: String,
            outcome: String,
            approach_frames: u32,
            frames: u32,
            lead_in_frames: u32,
            vo: Vec<String>,
            tut: Vec<String>,
            reason: String,
        }

        /// What happened between one row and the next: the wait frames, and the cues and tutorials the walk drained.
        #[derive(Default)]
        struct WalkAcc {
            wait_frames: u32,
            vo: Vec<String>,
            tut: Vec<String>,
        }

        impl WalkAcc {
            /// Drain the Lua-side VO and tutorial records into this accumulator.
            fn absorb(&mut self, sh: &ScriptHost) {
                let s: String = sh.eval("return __walk_drain()").unwrap_or_else(|e| panic!("walkthrough drain: {e}"));
                let (vo, tut) = s.split_once('\n').unwrap_or_else(|| panic!("walkthrough drain: no separator in {s:?}"));
                let split = |x: &str| x.split('\t').filter(|c| !c.is_empty()).map(str::to_string).collect::<Vec<_>>();
                self.vo.extend(split(vo));
                self.tut.extend(split(tut));
            }
        }

        /// The number of active objectives under the mission tree; also sets `__WALK_ACTIVE` to them, in tree order.
        fn active_objectives(sh: &ScriptHost) -> i64 {
            sh.eval("__WALK_ACTIVE = __walk_collect(__walk_root(), {}); return #__WALK_ACTIVE")
                .unwrap_or_else(|e| panic!("walkthrough: the objective tree: {e}"))
        }

        /// Whether the current objective's `IsCompleted` / `IsCancelled` (its own task state, read through the handle).
        fn objective_state(sh: &ScriptHost, method: &str) -> bool {
            sh.eval::<bool>(&format!("return __WALK_CUR:{method}()")).unwrap_or_else(|e| panic!("walkthrough {method}: {e}"))
        }

        /// A point inside a placed region's polygon (XZ): the bounds' centre when it holds, else the first holding point
        /// of a 15 x 15 grid over the bounds. `None` when the grid holds none.
        fn interior_point(shape: &mercs2_formats::lineregion::LineShape) -> Option<[f32; 2]> {
            let (x0, x1, z0, z1) = (shape.min_x, shape.max_x, shape.min_z, shape.max_z);
            let centre = [(x0 + x1) * 0.5, (z0 + z1) * 0.5];
            if shape.holds(centre[0], centre[1]) {
                return Some(centre);
            }
            const N: u32 = 16;
            for i in 1..N {
                for j in 1..N {
                    let x = x0 + (x1 - x0) * i as f32 / N as f32;
                    let z = z0 + (z1 - z0) * j as f32 / N as f32;
                    if shape.holds(x, z) {
                        return Some([x, z]);
                    }
                }
            }
            None
        }

        /// Arrive at the current objective's destination the way a player would finish a delivery: the hero leaves a
        /// seat, then stands at the destination. A region's destination is a point inside its polygon, at the hero's
        /// height (the polygon test is XZ only); a location's is the location's own position. Teleporting is allowed,
        /// so the walk checks the mission logic, not the travel: roads and the region wake on approach are not driven.
        /// Returns the destination for the report; `Err` names what the walker could not resolve.
        fn walk_arrive(host: &Rc<RefCell<GameScriptHost>>, sw: &Stream, sh: &ScriptHost, rig: &RefCell<FrameRig>, acc: &mut WalkAcc) -> Result<(String, u32), String> {
            let region: mercs2_script::Guid = sh
                .eval("return __WALK_CUR:GetConfig().vDestRegion")
                .map_err(|e| format!("walker: vDestRegion: {e}"))?;
            let loc: mercs2_script::Guid = sh
                .eval("return __WALK_CUR:GetConfig().vDestLoc")
                .map_err(|e| format!("walker: vDestLoc: {e}"))?;
            if region.raw() == 0 && loc.raw() == 0 {
                return Err("walker: the objective has neither vDestRegion nor vDestLoc".to_string());
            }
            if sh.eval::<bool>("return Object.InSeat(Player.GetPrimaryCharacter()) ~= nil").unwrap_or_else(|e| panic!("walkthrough seat: {e}")) {
                let left = sh
                    .eval::<bool>("return Vehicle.Exit(Player.GetPrimaryCharacter())")
                    .map_err(|e| format!("walker: leaving the vehicle: {e}"))?;
                if !left {
                    return Err("walker: the hero is seated and Vehicle.Exit refused".to_string());
                }
            }
            if region.raw() != 0 {
                let key = u32::try_from(region.raw()).map_err(|_| format!("walker: region 0x{:X} is not a u32 key", region.raw()))?;
                // The region's LineRegion is placed by the streaming world only while the hero is near it, so the walk
                // first goes to the region's own position and ticks until the shape is placed.
                let centre = host.borrow_mut().object_get_position(region.raw());
                teleport(sh, centre)?;
                let mut approach = 0u32;
                let shape = loop {
                    // Its points are placed (`placed`) once the streaming world has placed the region's record.
                    let found = sw.borrow().line_region_of(key).filter(|s| s.placed).cloned();
                    if let Some(shape) = found {
                        break shape;
                    }
                    if approach == WALK_PLACE_FRAMES {
                        return Err(format!("walker: region 0x{key:08X} has no placed LineRegion record {WALK_PLACE_FRAMES} frames after the hero reached its position"));
                    }
                    tick_frame(host, sw, sh, rig);
                    acc.absorb(sh);
                    approach += 1;
                };
                let [x, z] = interior_point(&shape).ok_or_else(|| format!("walker: region 0x{key:08X} has no interior point on a 15 x 15 grid"))?;
                let at = [x, centre[1], z];
                teleport(sh, at)?;
                let text = format!(
                    "region 0x{key:08X} entity ({:.2}, {:.2}, {:.2}) bounds x[{:.2}, {:.2}] z[{:.2}, {:.2}] points {}; hero at ({:.2}, {:.2}, {:.2})",
                    centre[0], centre[1], centre[2], shape.min_x, shape.max_x, shape.min_z, shape.max_z, shape.points.len(), at[0], at[1], at[2]
                );
                Ok((text, approach))
            } else {
                let key = u32::try_from(loc.raw()).map_err(|_| format!("walker: location 0x{:X} is not a u32 key", loc.raw()))?;
                let at = host.borrow_mut().object_get_position(loc.raw());
                teleport(sh, at)?;
                Ok((format!("loc 0x{key:08X} @ ({:.2}, {:.2}, {:.2})", at[0], at[1], at[2]), 0))
            }
        }

        /// Move the hero (`Player.GetAnyCharacter`, the objective's target) to `at`, metres.
        fn teleport(sh: &ScriptHost, at: [f32; 3]) -> Result<(), String> {
            sh.eval::<bool>(&format!("Object.SetPosition(Player.GetAnyCharacter(), {:?}, {:?}, {:?}); return true", at[0], at[1], at[2]))
                .map(|_| ())
                .map_err(|e| format!("walker: moving the hero: {e}"))
        }

        /// The walkthrough report as TSV: one row per objective the walk met, the last one being the frontier.
        /// `first_unported` is not captured: the `[unported]` lines are `println!`/`eprintln!` in about forty modules
        /// with no shared sink, and a test cannot read its own captured output.
        fn walkthrough_tsv(rows: &[WalkRow]) -> String {
            let mut s = String::from(
                "index\tobjective\tkind\ttarget\tdestination\toutcome\tapproach_frames\tframes\tlead_in_frames\tvo_cues\ttutorials\tfirst_unported\treason\n",
            );
            for r in rows {
                s.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\tnot captured\t{}\n",
                    r.index,
                    r.name,
                    r.kind,
                    r.target,
                    r.destination,
                    r.outcome,
                    r.approach_frames,
                    r.frames,
                    r.lead_in_frames,
                    r.vo.join(";"),
                    r.tut.join(";"),
                    r.reason,
                ));
            }
            s
        }

        /// The objective walkthrough: boots the retail world to the first objective, then drives each objective the
        /// live task tree holds, in turn, until one does not complete (the frontier). Per objective it reads the
        /// objective's own config (`vDestRegion` / `vDestLoc` / `vTgtInclude` / `sModuleName`, resolved through the
        /// Lua objects, nothing named in the walker), leaves a seat, moves the hero to the destination, and ticks up to
        /// [`WALK_OBJECTIVE_FRAMES`]. The objective's state is read through its own handle (`IsCompleted`,
        /// `IsCancelled`). A non-player target, or a kind other than `MrxTaskObjectiveDeliver`, is not driven: the walk
        /// stops there with `walker: kind X not driven` rather than faking completion.
        ///
        /// Teleporting is allowed (this checks the mission logic); travel effects (roads, the region wake on approach)
        /// need driven play and are not covered.
        ///
        /// Output: a TSV at `$MERCS2_WALKTHROUGH_REPORT`, else `<temp dir>/mercs2_walkthrough.tsv`, and the line
        /// `[walkthrough] reached N objectives; frontier: <name>: <reason>`, where N counts completed objectives. The
        /// assertion is a regression floor ([`WALK_FLOOR`]): those objectives must complete.
        #[test]
        fn objective_walkthrough_on_the_retail_mission() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);
            let (sh, level) = shipped_scripts(&host);
            sh.exec(WALK_LUA, "@walkthrough").unwrap_or_else(|e| panic!("walkthrough prelude: {e}"));
            host.borrow_mut().set_boot_context("chris");
            boot_as(&sh, &host, &sw, "chris", &level);
            sh.exec(WALK_TUTORIAL_LUA, "@walkthrough").unwrap_or_else(|e| panic!("walkthrough tutorial prelude: {e}"));
            let rig = frame_rig(&host, &sw);

            let mut rows: Vec<WalkRow> = Vec::new();
            let mut acc = WalkAcc::default();
            let mut completed_prev: Option<String> = None;
            let (frontier_name, frontier_reason) = loop {
                // The next objective: wait for one to become active.
                let mut active = active_objectives(&sh);
                while active == 0 && acc.wait_frames < WALK_APPEAR_FRAMES {
                    tick_frame(&host, &sw, &sh, &rig);
                    acc.wait_frames += 1;
                    acc.absorb(&sh);
                    active = active_objectives(&sh);
                }
                if active == 0 {
                    let after = completed_prev.clone().unwrap_or_else(|| "(boot)".to_string());
                    let reason = format!("walker: no objective became active within {WALK_APPEAR_FRAMES} frames");
                    rows.push(WalkRow {
                        index: rows.len() + 1,
                        name: format!("(after {after})"),
                        kind: "-".to_string(),
                        target: "-".to_string(),
                        destination: "-".to_string(),
                        outcome: "not active".to_string(),
                        approach_frames: 0,
                        frames: 0,
                        lead_in_frames: acc.wait_frames,
                        vo: std::mem::take(&mut acc.vo),
                        tut: std::mem::take(&mut acc.tut),
                        reason: reason.clone(),
                    });
                    break (format!("(after {after})"), reason);
                }

                // The first active objective, by tree order (one at a time, as the mission runs them).
                sh.exec("__WALK_CUR = __WALK_ACTIVE[1]", "@walkthrough").unwrap_or_else(|e| panic!("walkthrough select: {e}"));
                let name: String = sh.eval("return __WALK_CUR:GetName()").unwrap_or_else(|e| panic!("walkthrough name: {e}"));
                let kind: String = sh
                    .eval("return tostring(__WALK_CUR:GetConfig().sModuleName)")
                    .unwrap_or_else(|e| panic!("walkthrough kind: {e}"));
                let target: mercs2_script::Guid = sh
                    .eval("return __walk_target(__WALK_CUR)")
                    .unwrap_or_else(|e| panic!("walkthrough target: {e}"));
                let player_target: bool = sh
                    .eval("local t = __walk_target(__WALK_CUR); return t ~= nil and (t == Player.GetAnyCharacter() or t == Player.GetAllCharacters())")
                    .unwrap_or_else(|e| panic!("walkthrough player target: {e}"));
                println!("[walkthrough] objective {name:?} ({kind}) begins");
                let target_text = if player_target {
                    "player".to_string()
                } else if target.raw() == 0 {
                    "nil".to_string()
                } else {
                    format!("0x{:08X}", target.raw())
                };

                // What the walker can drive. Anything else is the frontier, named by what it is.
                let mut stop: Option<String> = if kind != WALK_DELIVER_KIND {
                    Some(format!("walker: kind {kind} not driven"))
                } else if !player_target {
                    Some(format!(
                        "walker: kind deliver-object not driven: vTgtInclude is {target_text}, not the player (the object's own delivery is not modelled)"
                    ))
                } else {
                    None
                };
                let mut destination = String::new();
                let mut approach_frames = 0u32;
                let mut frames = 0u32;
                let mut outcome = "not driven".to_string();
                if stop.is_none() {
                    match walk_arrive(&host, &sw, &sh, &rig, &mut acc) {
                        Ok((text, approach)) => {
                            destination = text;
                            approach_frames = approach;
                        }
                        Err(reason) => stop = Some(reason),
                    }
                }
                if stop.is_none() {
                    outcome = "not completed".to_string();
                    while frames < WALK_OBJECTIVE_FRAMES {
                        tick_frame(&host, &sw, &sh, &rig);
                        frames += 1;
                        acc.absorb(&sh);
                        if objective_state(&sh, "IsCompleted") {
                            outcome = "completed".to_string();
                            break;
                        }
                        if objective_state(&sh, "IsCancelled") {
                            outcome = "cancelled".to_string();
                            break;
                        }
                    }
                }
                let done = outcome == "completed";
                println!("[walkthrough] objective {name:?}: {outcome} after {frames} frames (approach {approach_frames})");
                let reason = match (&stop, done) {
                    (Some(r), _) => r.clone(),
                    (None, true) => String::new(),
                    (None, false) => format!("walker: {outcome} within {WALK_OBJECTIVE_FRAMES} frames"),
                };
                rows.push(WalkRow {
                    index: rows.len() + 1,
                    name: name.clone(),
                    kind,
                    target: target_text,
                    destination,
                    outcome,
                    approach_frames,
                    frames,
                    lead_in_frames: acc.wait_frames,
                    vo: std::mem::take(&mut acc.vo),
                    tut: std::mem::take(&mut acc.tut),
                    reason: reason.clone(),
                });
                acc.wait_frames = 0;
                if done {
                    completed_prev = Some(name);
                    continue;
                }
                break (name, reason);
            };

            let completed = rows.iter().filter(|r| r.outcome == "completed").count();
            let tsv = walkthrough_tsv(&rows);
            let path = std::env::var_os("MERCS2_WALKTHROUGH_REPORT")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::env::temp_dir().join("mercs2_walkthrough.tsv"));
            std::fs::write(&path, &tsv).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
            print!("{tsv}");
            println!("[walkthrough] report: {}", path.display());
            println!("[walkthrough] reached {completed} objectives; frontier: {frontier_name}: {frontier_reason}");
            for floor in WALK_FLOOR {
                assert!(
                    rows.iter().any(|r| r.name == floor && r.outcome == "completed"),
                    "the regression floor: {floor:?} must complete (report: {})",
                    path.display()
                );
            }
        }

        #[test]
        fn boot_flow_against_a_populated_world() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);

            let (sh, level) = shipped_scripts(&host);
            host.borrow_mut().set_boot_context("chris");
            boot_as(&sh, &host, &sw, "chris", &level);

            let (lines, complete, layers) = {
                let h = host.borrow();
                (h.lua_log_lines, h.world_load_complete, h.world_layers_loaded)
            };
            println!("[boot] populated world: lines={lines} layers={layers} complete={complete}");
            assert!(layers, "every streaming layer request must be fulfilled");

            // THE BOAT GATE FIRES. `VzaCon001.StandardSetup` arms
            // `Event.Create(Event.ObjectHibernation, {uBoat, "a"}, _PutPlayersInBoat, {uBoat})`
            // (`vz/vzacon001.lua:120`) and waits. The condition is polled: the `vz_state_vzacon001`
            // layer places the boat, the hibernation grid activates it near the hero, and the poll
            // sees state 2 and runs `_PutPlayersInBoat`.
            //
            // `Net.SendEvent_ForceClientTether()` is that function's LAST statement (`:112-114`), so seeing
            // it recorded proves the whole body ran — players enumerated, characters seated via
            // `Vehicle.Enter`, seat events armed — not merely that the callback was entered.
            //
            // Asserted instead of the `[lua]` line count because `_PutPlayersInBoat` contains no
            // `Debug.Printf`: the boot genuinely advances here while `lines` does not move at all.
            let boat = host.borrow_mut().guid_by_name("VzaCon001_StartingBoat");
            let boat_state = host.borrow().guids().borrow().state(boat as u32);
            let hero = host.borrow().hero_position();
            assert!(
                host.borrow().net_events.iter().any(|(v, _)| v == "SendEvent_ForceClientTether"),
                "expected `_PutPlayersInBoat` to run to completion via the woken boat's \
                 ObjectHibernation gate; it did not (boat {boat:#x} state {boat_state:?}, hero at {hero:?}). \
                 Check that the `vz_state_vzacon001` layer loaded (its record's status), that the boat's \
                 name is in the name index, and that the boat activated (its SceneObject state reached 2 \
                 with the hero as viewer)."
            );

            // ...and the mission actually STARTS. `AddPdaObjective` is issued by the objective system once
            // `VzaCon001` is running, which only happens after `EnsureHeroesInBoat` → `AssetsLoaded`. This is
            // the difference between "the load machine said done" and "the first mission is live": the boot
            // now reaches `VZA001: Go to the Beach`.
            assert!(
                host.borrow().net_events.iter().any(|(v, _)| v == "SendEvent_AddPdaObjective"),
                "expected the first mission objective to be posted once VzaCon001 started; it was not — \
                 the seat chain (`EnsureHeroesInBoat` → `AssetsLoaded`) did not complete"
            );

            // THE WHOLE WORLD LOAD COMPLETES. loadprobe phase 20 — GlobalEnter, act staging, mission-flow
            // init, WaitForStreaming, and the `WifMissionFlow.Refresh → Exit(WAITFORGAME)` that reaches
            // GlobalExit ("world fully loaded").
            //
            // This was a tracked frontier rather than an assertion until the two producers landed: the
            // `ObjectHibernation` condition (polled against activation state) and the `ObjectInSeat`
            // fire (`Vehicle.Enter` → `take_pending_seat_events`). The chain it unblocks is
            // `vz/vzacon001.lua` end to end — boat wakes → `_PutPlayersInBoat` seats both heroes →
            // `EnsureHeroesInBoat` sees the last one in → `AssetsLoaded` → `MrxMissionFlow._OnAssetsLoaded`
            // (`:261-266`).
            assert!(
                complete,
                "the world-load state machine must reach GlobalExit - Complete; it did not ({lines} `[lua]` \
                 lines). Check, in order: the boat wakes (the `vz_state_vzacon001` layer loaded and the \
                 boat activated), `_PutPlayersInBoat` ran (SendEvent_ForceClientTether above), and the \
                 seat events fired (`Vehicle.Enter` → `pump_resident`'s seat drain → \
                 `EnsureHeroesInBoat` → `AssetsLoaded`)."
            );
            // A completed load must still have run the game's Lua deep — `complete` alone could in
            // principle be reached by a state machine that skipped the content.
            // 2,962 at 463. The 3,377 before it held 421 repeats of "Setting asset request max", printed while
            // `Sys.GetAssetRequestMax` answered a constant; the original prints that line once a run.
            assert!(lines > 2_900, "a real load runs the game's Lua deep; got {lines} `[lua]` lines");
        }

        /// The boot joins the player the way retail does: the engine calls the stored
        /// `MrxPlayer.OnPlayerJoined` with `(0, "player", {iIndex, iUpgrade, iCostume}, true, 0)`
        /// (`0x006CD410`, record from `0x006D7890`), which spawns the hero, binds the local player, and has
        /// `MrxGuiManager.CreateGui` request the four GUI layouts. The layouts answer on a later script
        /// update (the drain, x360 `FUN_8230A838`), after the rest of `OnPlayerJoined` has run
        /// (`mrxplayer.lua:176-227`, `mrxguimanager.lua:4-16`), and `MrxBootstrap._GuiLoaded` fires once
        /// all four are in (`mrxguimanager.lua:75-79`).
        ///
        /// The widgets the boot leaves are retail's at the same point. The new-game first-mission-start
        /// capture's widget manager holds 372 widgets: 87 base, 228 image, 41 text, 7 sprite, 2 movie,
        /// 6 flash and 1 minimap ([`widgets_20261103_new-game-first-mission-start.tsv`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hud_pda/gates/widgets_20261103_new-game-first-mission-start.tsv),
        /// the `type` column).
        /// The corpus host's DEPS are the shipped ones: every script of the vendored corpus compiled and
        /// read for its literal `import`/`inherit` calls ([`mercs2_script::ScriptResource::from_source`])
        /// lists the DEPS, and makes the inherit count, that its container in the base archive stores
        /// (`vz.wad` for `resident/` and `vz/`, `shell.wad` for `shell/`).
        #[test]
        fn the_corpus_scripts_derive_the_deps_the_base_archives_store() {
            let vz = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let shell = std::path::Path::new(&vz).with_file_name("shell.wad").to_string_lossy().into_owned();
            let root = mercs2_script::corpus::root().expect("the vendored corpus ships with mercs2_script");
            let (mut compared, mut absent, mut wrong) = (0usize, Vec::new(), Vec::new());
            for (wad, dirs) in [(vz.clone(), &["resident", "vz"][..]), (shell, &["shell"][..])] {
                let stored = crate::gfx_pass::WadImages::open(&[wad.clone()]).unwrap_or_else(|e| panic!("{wad}: {e}")).take_scripts();
                for dir in dirs {
                    let mut files: Vec<_> = std::fs::read_dir(root.join(dir)).expect("corpus dir").flatten().map(|e| e.path()).collect();
                    files.sort();
                    for path in files.iter().filter(|p| p.extension().and_then(|s| s.to_str()) == Some("lua")) {
                        let stem = path.file_stem().and_then(|s| s.to_str()).expect("stem").to_string();
                        // The decompile named `vz`'s master by its content.
                        let name = if stem == CORPUS_VZ_MASTER_SCRIPT { "vz" } else { stem.as_str() };
                        let Some(want) = stored.get(&pandemic_hash_m2(name)) else {
                            absent.push(format!("{dir}/{stem}"));
                            continue;
                        };
                        let src = std::fs::read_to_string(path).expect("corpus source");
                        let got = mercs2_script::ScriptResource::from_source(&stem, &src).unwrap_or_else(|e| panic!("{dir}/{stem}: {e}"));
                        compared += 1;
                        if (got.deps.as_slice(), got.inherits) != (want.deps.as_slice(), want.inherits) {
                            wrong.push(format!("{dir}/{stem}: derived {:08X?} / {}, stored {:08X?} / {}", got.deps, got.inherits, want.deps, want.inherits));
                        }
                    }
                }
            }
            println!("[deps] {compared} corpus scripts compared; {} not in their base archive: {absent:?}", absent.len());
            assert!(wrong.is_empty(), "derived DEPS differ from the stored ones:\n{}", wrong.join("\n"));
            // `Init` and `Multi` are corpus files no base-archive script is named after.
            assert_eq!(absent, ["resident/Init", "resident/Multi"], "corpus files with no script in their base archive");
            assert_eq!(compared, 380, "corpus scripts compared");
        }

        /// Every script resource of the new-game capture (`20261103_new-game-first-mission-start.dmp`,
        /// the objects with vtable `0x00BB4498`) that is ready (state `+0x44 & 0xF` = 5) with a pass
        /// stamp `+0x48` of at most 46, as `name pass`: the passes the boot makes, through the pause
        /// screen's and the PDA's layouts. Read with `mercs2_probe dump-find` / `dump-read`.
        const NEW_GAME_SCRIPT_PASSES: &str = "mrxutil_shell 20,mrxguibase 21,mrxguinumericbox 21,mrxguidialogbox 22,mrxgui 23,mrxguishellbootstrap 24,mrxmusic 25,mrxsoundcategories 25,mrxsound 27,mrxsoundbanks 27,mrxsoundbootstrap 27,levelbootstrap 28,gamebootstrap 29,mrxguiloadscreen 30,mrxguiloadlayout 31,mrxguimanager 32,mrxguicinematic 33,mrxguicinematiclayout 34,mrxguiattractmode 35,mrxguiattractlayout 36,wifbios 37,wifcheatstockpile 37,wifstarterdata 37,mrxsupportdesignatorsmoke 37,mrxsupportdesignatorflare 37,mrxmultipagemenu 37,mrxguihudactionhijack 37,inheritable 37,mrxguitutorial 37,wifequipmentdata 37,wifbriefingdata 37,wifhqdata 37,mrxtaskstate 37,mrxguihudfactiongauge 37,mrxsupportdesignator 37,mrxtutorialmanager 37,mrxsupportdesignatorbeacon 37,mrxsubtitle 37,stagingact1 38,wifpmcgarage 40,wifvzboundary 40,wifvzregionnames 40,mrxtankbuster 40,mrxgunship 40,mrxsupporttransit 40,mrxstrategicmissile 40,munitions 40,mrxsupportmanager 40,mrxharmstrike 40,mrxmunitionspickup 40,mrxcoop 40,friendlygate 40,mrxpmc 40,mrxbombingrun 40,mrxartillery 40,mrxutil 40,mrxverifymanager 40,mrxmissionflow 40,enemyblippable 40,mrxstartermanager 40,mrxmoab 40,mrxcinematic 40,mrxplayer 40,hero 40,mrxhq 40,mrxstarter 40,mrxguisupportshop 40,mrxstatsmanager 40,blippable 40,mrxcruisemissile 40,mrxparkinglotmanager 40,mrxguiinterface 40,mrxguisatellite 40,mrxguigarage 40,mrxcheatbootstrap 40,mrxboatdelivery 40,dangerousbuilding 40,wifmissiondata 40,wifmissionflow 40,wifhints 40,wifpmcinterior 40,wifrecommendationdata 40,wiffreeplay 40,mrxclusterbomb 40,mrxfuelairbomb 40,mrxshop 40,mrxsatclusterbomb 40,mrxsupportdata 40,mrxactionhijack 40,mrxsupportcopterdelivery 40,mrxsupportdesignatorlaser 40,mrxsoldierdelivery 40,mrxstate 40,homingmissile 40,mrxachievements 40,mrxoilcon002delivery 40,mrxsupport 40,antiair 40,mrxbunkerbuster 40,mrxhqmanager 40,mrxdaisycutter 40,mrxguihudmessage 40,mrxtimer 40,mrxplaystate 40,mrxsupportpickup 40,mrxrocketartillery 40,mrxvosequence 40,mrxguibootstrap 40,mrxunlockfanfare 40,mrxfactionmanager 40,mrxrewarddata 40,mrxsatelliteguidedbomb 40,mrxsupportdelivery 40,mrxcombatairpatrol 40,mrxtaskobjective 40,mrxtask 40,mrxcarpetbomb 40,mrxlaserguidedbomb 40,mrxcratedelivery 40,mrxtransit 40,mrxbootstrap 40,mrxsupportdesignatorsatellite 40,mrxlayermanager 40,mrxsmartbomb 40,mrxsurgicalstrike 40,wifvzatmosphere 41,wifvzambience 42,vz 43,mrxshootinggallery 43,mrxguipausescreen 44,mrxguipauselayout 45,mrxguipda 46";

        #[test]
        fn boot_joins_through_on_player_joined_and_builds_the_gui() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            // The capture's display (`[0x00DFC328]`, 1600×900).
            host.borrow_mut().set_display([1600, 900]).unwrap();
            let (sw, _) = retail_world(&host);
            // The scripts `vz.wad` ships on the host the game runs (no auto-stub layer: a name no
            // module defines reads nil, as in retail).
            let level = host.borrow().get_level_name();
            let sh = {
                let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
                let assets = crate::asset::AssetSource::open(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
                level_script_host(host.clone(), assets).unwrap_or_else(|e| panic!("{e}"))
            };
            // Note each step as it runs, through the engine's own surface only: the modules run in the
            // master's pass, inside the boot, so the notes wrap the bindings before it. The callbacks
            // the scripts store by value are noted where they reach the engine (`OnPlayerJoined`,
            // through `Player.SetPlayerJoinedCallback`) or by the line each prints first
            // (`_LocalPlayerJoined` "local player joined", `_GuiLoaded` "gui loaded",
            // mrxbootstrap.lua:28-29, 40-41).
            sh.exec(
                r#"__order = {}
                   local function note(s) __order[table.getn(__order) + 1] = s end
                   local function wrap(t, k, label)
                     local f = t[k]
                     assert(type(f) == "function", k)
                     t[k] = function(...) note(label(...)); return f(...) end
                   end
                   local fSetJoined = Player.SetPlayerJoinedCallback
                   assert(type(fSetJoined) == "function", "SetPlayerJoinedCallback")
                   Player.SetPlayerJoinedCallback = function(f, ...)
                     local fNoted = f and function(id, name, cfg, isLocal, localId)
                       note("OnPlayerJoined " .. id .. " '" .. name .. "' " .. cfg.iIndex .. "," .. cfg.iUpgrade
                         .. "," .. cfg.iCostume .. " " .. tostring(isLocal) .. " " .. localId)
                       return f(id, name, cfg, isLocal, localId)
                     end
                     return fSetJoined(fNoted, ...)
                   end
                   local fPrintf = Debug.Printf
                   assert(type(fPrintf) == "function", "Printf")
                   Debug.Printf = function(s, ...)
                     if s == "local player joined" then note("_LocalPlayerJoined") elseif s == "gui loaded" then note("_GuiLoaded") end
                     return fPrintf(s, ...)
                   end
                   wrap(Player, "GetProfileCostume", function() return "Player.GetProfileCostume" end)
                   wrap(Pg, "Spawn", function(s) return "Pg.Spawn " .. tostring(s) end)
                   wrap(Player, "BindToLocal", function(i, l) return "Player.BindToLocal " .. i .. " " .. l end)
                   wrap(Ai, "AddSubject", function() return "Ai.AddSubject" end)
                   wrap(Event, "Post", function(s) return "Event.Post " .. tostring(s) end)
                   -- Who creates each widget, by the innermost of these scripts on the stack.
                   __creators = {}
                   local tScripts = {"mrxpmc", "mrxguiloadscreen", "mrxguiattract", "mrxguicinematic", "mrxguipause"}
                   for k, f in pairs(_GuiInternal) do
                     if type(f) == "function" and string.find(k, "^Create.*Widget$") then
                       _GuiInternal[k] = function(...)
                         local s = debug.traceback()
                         local at, who = nil, "other"
                         for _, sScript in ipairs(tScripts) do
                           local i = string.find(s, sScript, 1, true)
                           if i and (at == nil or i < at) then at, who = i, sScript end
                         end
                         __creators[table.getn(__creators) + 1] = who
                         return f(...)
                       end
                     end
                   end
                   local fImport = dynamic_import
                   dynamic_import = function(sName, fCallback, tData)
                     -- The importer is the caller's module (`_SYS._GETFENV(2)` of the call below):
                     -- this note runs in its env.
                     setfenv(1, getfenv(2))
                     note("dynamic_import " .. sName)
                     local fNoted = fCallback and function(...) note("loaded " .. sName); return fCallback(...) end
                     -- Not a tail call: `_SYS._GETFENV(2)` raises for a tail-called level, in retail too.
                     local bQueued = fImport(sName, fNoted, tData)
                     return bQueued
                   end"#,
                "@g5",
            )
            .expect("the G5 notes install");
            host.borrow_mut().set_boot_context("chris");
            boot_as(&sh, &host, &sw, "chris", &level);

            let order: String = sh.eval("return table.concat(__order, '\\n')").expect("the notes read back");
            let want = [
                "OnPlayerJoined 0 'player' 2,0,0 true 0",
                "Player.GetProfileCostume",
                "Pg.Spawn chris",
                "Player.BindToLocal 0 0",
                "dynamic_import MrxGuiHudLayout2",
                "dynamic_import MrxGuiBinocularsLayout",
                "dynamic_import MrxGuiSatelliteLayout",
                "dynamic_import MrxGuiPdaLayout",
                "Ai.AddSubject",
                "_LocalPlayerJoined",
                "Event.Post mpPlayerJoin",
                "loaded MrxGuiHudLayout2",
                "loaded MrxGuiBinocularsLayout",
                "loaded MrxGuiSatelliteLayout",
                "loaded MrxGuiPdaLayout",
                "_GuiLoaded",
            ];
            let mut rest = order.lines();
            for step in want {
                assert!(rest.any(|l| l == step), "the boot never reached {step:?} in retail order; the notes:\n{order}");
            }
            // Only the join makes a local player (`GetLocalPlayer` is nil before `BindToLocal`), so
            // `MrxPlayer.SetLocalPlayerJoinedCallback` does not call it at `MrxBootstrap.Start`.
            let local_joins = order.lines().filter(|l| *l == "_LocalPlayerJoined").count();
            assert_eq!(local_joins, 1, "_LocalPlayerJoined runs once, from OnPlayerJoined; the notes:\n{order}");

            // The order the boot's first widgets come in. The new-game capture's widget slots 6..28
            // (ws-hud3's reading of its widget manager): the loadscreen and save box, the attract
            // layout, the cinematic layout, `MrxPmc.Init`'s hi-score widget (slot 25,
            // mrxpmc.lua:40-42, 484-491), then the pause layout. `MrxPmc` runs in the master's pass
            // (its resource's pass stamp is 40 in the same capture, after the loadscreen's 30, the
            // cinematic's 33 and the attract mode's 35, before the pause screen's 44).
            let creators: Vec<String> = sh
                .eval::<mercs2_script::mercs2_luac::rt::Table>("return __creators")
                .expect("the creators read back")
                .sequence_values::<String>()
                .collect::<Result<_, _>>()
                .expect("creator names");
            let first = |who: &str| creators.iter().position(|c| c == who).unwrap_or_else(|| panic!("no widget from {who}: {creators:?}"));
            let seen = [first("mrxguiloadscreen"), first("mrxguiattract"), first("mrxguicinematic"), first("mrxpmc"), first("mrxguipause")];
            assert!(seen.windows(2).all(|w| w[0] < w[1]), "first widgets of loadscreen, attract, cinematic, MrxPmc, pause at {seen:?}: {creators:?}");
            // The capture holds it at slot 25; here it is the 26th widget created.
            assert_eq!(first("mrxpmc"), 25, "MrxPmc's widget is the 26th created, slot 25 in the capture: {creators:?}");

            // The loader's passes against the capture's: every script resource the capture shows
            // ready by pass 46 (`+0x48`, [`NEW_GAME_SCRIPT_PASSES`]) is ready here, and the passes they
            // became ready in group and order them the same way (the numbers differ: retail's first 19
            // passes stepped scripts whose blocks were still streaming in).
            let mut rows: Vec<(&str, u64)> = NEW_GAME_SCRIPT_PASSES
                .split(',')
                .map(|r| {
                    let (name, pass) = r.split_once(' ').expect("name pass");
                    (name, pass.parse().expect("pass"))
                })
                .collect();
            rows.sort_by_key(|r| r.1);
            let ours: Vec<(&str, u64, u64)> = rows
                .iter()
                .map(|&(name, pass)| {
                    assert_eq!(sh.script_state(name), 5, "{name} is ready in the capture (pass {pass})");
                    (name, pass, sh.script_stamp(name).expect("a ready script was stepped"))
                })
                .collect();
            let wrong: Vec<String> = ours
                .windows(2)
                .filter(|w| (w[0].1 == w[1].1) != (w[0].2 == w[1].2) || w[0].2 > w[1].2)
                .map(|w| format!("{} {}/{} then {} {}/{}", w[0].0, w[0].1, w[0].2, w[1].0, w[1].1, w[1].2))
                .collect();
            assert!(wrong.is_empty(), "scripts whose pass (capture/ours) groups or orders differently:\n{}", wrong.join("\n"));

            // `CreateGui` cached the local player's named widgets (`mrxguimanager.lua:58-64`).
            let cached: bool = sh
                .eval("return MessageBox ~= nil and Minimap ~= nil and ObjectiveTray ~= nil and SubtitleBuffer ~= nil and MapLabel ~= nil")
                .unwrap();
            assert!(cached, "CreateGui did not cache MessageBox/Minimap/ObjectiveTray/SubtitleBuffer/MapLabel");

            let mut kinds: HashMap<&str, usize> = HashMap::new();
            {
                let mut h = host.borrow_mut();
                let tree = h.widgets();
                for (_, w) in tree.iter() {
                    use crate::widgets::WidgetKind as K;
                    let kind = match w.kind {
                        K::Container => "base",
                        K::Image => "image",
                        K::Text => "text",
                        K::Sprite => "sprite",
                        K::Movie => "movie",
                        K::Flash => "flash",
                        K::Minimap => "minimap",
                    };
                    *kinds.entry(kind).or_default() += 1;
                }
            }
            let retail: HashMap<&str, usize> =
                [("base", 87), ("image", 228), ("text", 41), ("sprite", 7), ("movie", 2), ("flash", 6), ("minimap", 1)].into();
            assert_eq!(kinds, retail, "the boot's widgets by type, against the new-game first-mission-start capture");

            // G1 against the same capture's manager (`g1_manager.py`): the slot array's capacity and
            // append index, the length of the draw list, and every widget's row (type, viewport, mode,
            // anchors, all ten flags, colour bits, parent or not, on the draw list or not). Slots 6..28
            // are the GUI layouts the loader finishes in a different order than the port (the MrxPmc
            // dummy widget takes slot 25 in the capture; the port's loader runs a module's Init from its
            // queue once the module's DEPS allow, in an order the capture does not share), so those 23
            // rows are compared as a set; every other slot is compared
            // one to one. The update list is not compared: 12 text widgets, 14 image widgets, 6 base
            // widgets and the movies hold update references the text layout, the image transience and
            // the movie playback take, which the port does not model yet.
            //
            // `HUD_STATE_SLOTS` are the rows that differ, all written by layout event handlers after
            // the boot (the capture is the first mission start; the port's boot ends before the engine
            // feeds these events): the reticle (30..47, `MrxGuiHudReticle`), the explosive and gun ammo
            // counters (53..70 and 71..93, `MrxGuiHudAmmoCountersNew`: `GuiShowAmmoCounter`,
            // `GuiWeaponEquippedUpdate`, `GuiAmmoUpdate`; their count texts 70 and 90..92 also take
            // their colour there) and the tutorial text (217, `MrxGuiTutorial`); the health counter
            // (94..102, `MrxGuiHudHealthCounter`) matches since the checker reads the hero's boat. Their visible flag
            // and alpha (and, on 70, the text colour) are what the capture holds after those
            // events. The list shrinks as the engine feeds the events.
            const HUD_STATE_SLOTS: &[usize] = &[
                31, 32, 33, 35, 36, 37, 38, 43, 44, 45, 46, 56, 57, 58, 60, 61, 62, 64, 65, 66, 67, 68, 69, 70, 74, 75, 76,
                78, 79, 80, 81, 82, 84, 85, 86, 87, 88, 89, 90, 91, 92, 217,
            ];
            let table = include_str!("../../mercs2_ui/tests/g1/new_game.tsv");
            let mut lines = table.lines();
            let header = lines.next().expect("the table has a header comment");
            assert!(header.contains("capacity 384 append 256 draw_list 284 update_list 14"), "{header}");
            {
            let mut h = host.borrow_mut();
            let tree = h.widgets();
            let want_slots: Vec<(usize, String)> = lines
                .filter(|l| !l.starts_with('#') && !l.starts_with("slot\t"))
                .map(|l| {
                    let r: Vec<&str> = l.split('\t').collect();
                    let flag = |i: &str| if i == "-1" { "-" } else { "+" };
                    (r[0].parse().unwrap(), format!("tag {} vp {} mode {} h {} v {} flags {} parent {} draw {} colour {}", r[1], r[5], r[6], r[7], r[8], r[9], flag(r[4]), flag(r[2]), r[12]))
                })
                .collect();
            let got_slots: Vec<(usize, String)> = tree
                .iter()
                .map(|(slot, w)| {
                    use crate::widgets::WidgetKind as K;
                    let tag = match w.kind {
                        K::Container => 0,
                        K::Image => 1,
                        K::Text => 2,
                        K::Minimap => 3,
                        K::Movie => 4,
                        K::Flash => 6,
                        K::Sprite => 7,
                    };
                    let mode = match w.fullscreen {
                        crate::widgets::Fullscreen::Off => 0,
                        crate::widgets::Fullscreen::On => 1,
                        crate::widgets::Fullscreen::Letterbox => 2,
                        crate::widgets::Fullscreen::PanAndScan => 3,
                    };
                    let flags: String = [w.hovered, w.highlightable, w.visible, w.sleep, w.use_resolution_correction, w.relative_to_parent, w.ignores_pause, w.active, w.deactivating, w.activating]
                        .iter()
                        .map(|b| if *b { '1' } else { '0' })
                        .collect();
                    let on = |b: bool| if b { "+" } else { "-" };
                    let colour = w.color.map(|c| format!("{:08X}", c.to_bits())).join(",");
                    (slot as usize, format!(
                        "tag {tag} vp {} mode {mode} h {} v {} flags {} parent {} draw {} colour {}",
                        w.viewport,
                        w.h_anchor,
                        w.v_anchor,
                        flags,
                        on(w.parent.is_some()),
                        on(tree.active_list().contains(&slot)),
                        colour,
                    ))
                })
                .collect();
            assert_eq!(tree.slot_capacity(), (384, 256), "the slot array after 372 widgets");
            assert_eq!(tree.active_list().len(), 284, "the draw list");
            let mut differing: Vec<usize> = Vec::new();
            for ((ws, wr), (gs, gr)) in want_slots.iter().zip(got_slots.iter()) {
                assert_eq!(ws, gs, "the same slots");
                if !(6..=28).contains(ws) && wr != gr {
                    differing.push(*ws);
                }
            }
            assert_eq!(differing, HUD_STATE_SLOTS, "the slots whose rows differ from the capture's");
            let mut want: Vec<String> = want_slots.iter().filter(|(s, _)| (6..=28).contains(s)).map(|(_, r)| r.clone()).collect();
            let mut got: Vec<String> = got_slots.iter().filter(|(s, _)| (6..=28).contains(s)).map(|(_, r)| r.clone()).collect();
            want.sort();
            got.sort();
            let only_port: Vec<&String> = got.iter().filter(|r| !want.contains(r)).collect();
            let only_capture: Vec<&String> = want.iter().filter(|r| !got.contains(r)).collect();
            assert!(
                only_port.is_empty() && only_capture.is_empty(),
                "the boot's widget rows against the capture's: {} only in the port, {} only in the capture\nport:\n{}\ncapture:\n{}",
                only_port.len(),
                only_capture.len(),
                only_port.iter().take(40).map(|s| s.as_str()).collect::<Vec<_>>().join("\n"),
                only_capture.iter().take(40).map(|s| s.as_str()).collect::<Vec<_>>().join("\n"),
            );
            assert_eq!(got, want, "the same rows, the same number of times");
            }

            // G1's `+0x130` against the same capture (`g1/new_game_image_textures.tsv`): every Image widget holds the
            // texture hash `SetImageTexture` (`0x005B7110` -> `0x006B8800`) stored, a layout's name hashed by
            // `Hash_String` or a handle the HUD posted (slot 57's `explosives_grenade_2` 0xB8B97569 is no layout's
            // name: the Grenade's WeaponUI TEXTURE, a light userdata). Slots 6..28 are compared as a set (the
            // loader's order, as above); every other slot one to one.
            {
                let h = host.borrow();
                let tree = h.widgets_ref();
                let rows = |s: &str| -> Vec<(usize, u32)> {
                    s.lines()
                        .filter(|l| !l.starts_with('#') && !l.starts_with("slot\t"))
                        .map(|l| {
                            let r: Vec<&str> = l.split('\t').collect();
                            (r[0].parse().unwrap(), u32::from_str_radix(r[1], 16).unwrap())
                        })
                        .collect()
                };
                let want = rows(include_str!("../../mercs2_ui/tests/g1/new_game_image_textures.tsv"));
                let got: Vec<(usize, u32)> = tree
                    .iter()
                    .filter(|(_, w)| w.kind == crate::widgets::WidgetKind::Image)
                    .map(|(slot, w)| (slot as usize, w.image.as_ref().unwrap_or_else(|| panic!("Image widget {slot} has no image data")).texture))
                    .collect();
                let outside = |v: &[(usize, u32)]| -> Vec<(usize, u32)> { v.iter().copied().filter(|(s, _)| !(6..=28).contains(s)).collect() };
                let inside = |v: &[(usize, u32)]| -> Vec<u32> {
                    let mut t: Vec<u32> = v.iter().filter(|(s, _)| (6..=28).contains(s)).map(|&(_, t)| t).collect();
                    t.sort();
                    t
                };
                assert_eq!(inside(&got), inside(&want), "slots 6..28's Image textures as a set");
                let (got_o, want_o) = (outside(&got), outside(&want));
                assert_eq!(got_o.iter().map(|r| r.0).collect::<Vec<_>>(), want_o.iter().map(|r| r.0).collect::<Vec<_>>(), "the same Image slots");
                // The one that differs is written by a layout event handler after the boot (it is in
                // `HUD_STATE_SLOTS`): 57, the explosive icon, holds the Grenade's WeaponUI TEXTURE
                // `explosives_grenade_2` (`MrxGuiHudAmmoCountersNew` on `GuiWeaponEquippedUpdate`'s
                // `uNewCurrentExplosive`) where the boot leaves the layout's `explosives_grenade_1`. Slot 101 holds
                // `HUD_vehicle_armor_1` as the capture does (`MrxGuiHudHealthCounter`, the hero seated on the boat).
                const TEXTURE_AFTER_BOOT: &[(usize, u32, u32)] = &[(57, 0x96B2_841E, 0xB8B9_7569)];
                let differing: Vec<(usize, u32, u32)> = got_o.iter().zip(&want_o).filter(|(g, w)| g != w).map(|(g, w)| (g.0, g.1, w.1)).collect();
                println!(
                    "[image textures] {} Image widgets compared with the capture's +0x130: {} equal, {} written after the boot",
                    got.len(),
                    got.len() - differing.len(),
                    differing.len()
                );
                assert_eq!(differing, TEXTURE_AFTER_BOOT, "the Image slots whose texture differs from the capture's (slot, port, capture)");
                assert!(TEXTURE_AFTER_BOOT.iter().all(|r| HUD_STATE_SLOTS.contains(&r.0)));
            }

            // The widget pass's quads (`crate::widget_pass::quads`) against the same capture: every Image
            // and Sprite the pass lists carries its widget's rect and colour, and on every slot whose
            // state the boot leaves as the capture holds it (all but `HUD_STATE_SLOTS`) the rect is the
            // capture's corrected rect (`g2/new_game.tsv`, `captured`) and the colour the capture's
            // (`g1/new_game.tsv`), bit for bit.
            {
                let bits = |s: &str| -> Vec<u32> { s.split(',').map(|b| u32::from_str_radix(b, 16).unwrap()).collect() };
                let rects: HashMap<usize, Vec<u32>> = include_str!("../../mercs2_ui/tests/g2/new_game.tsv")
                    .lines()
                    .filter(|l| !l.starts_with('#') && !l.starts_with("slot\t"))
                    .map(|l| {
                        let r: Vec<&str> = l.split('\t').collect();
                        (r[0].parse().unwrap(), bits(r[r.len() - 1]))
                    })
                    .collect();
                let colours: HashMap<usize, Vec<u32>> = table
                    .lines()
                    .filter(|l| !l.starts_with('#') && !l.starts_with("slot\t"))
                    .map(|l| {
                        let r: Vec<&str> = l.split('\t').collect();
                        (r[0].parse().unwrap(), bits(r[12]))
                    })
                    .collect();
                let h = host.borrow();
                let tree = h.widgets_ref();
                let vz = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
                let mut assets = crate::asset::AssetSource::discover(&vz, &[]).unwrap_or_else(|e| panic!("{e}"));
                let mut cache = crate::widget_pass::FontCache::default();
                let all = crate::widget_pass::quads(tree, 2, &mut crate::widget_pass::AssetFonts(&mut assets, &mut cache)).expect("the boot's quads");
                let is_text = |q: &crate::widget_pass::WidgetQuad| tree.get(q.widget).map(|w| w.kind) == Some(crate::widgets::WidgetKind::Text);
                let glyphs = all.iter().filter(|q| is_text(q)).count();
                assert!(glyphs > 0, "the HUD's counters are drawn as glyph quads");
                // The Minimap's own draws (rim `0x6201B0`, owner sign `0x61FC90`) are no Image or Sprite quads.
                let is_minimap = |q: &crate::widget_pass::WidgetQuad| tree.get(q.widget).map(|w| w.kind) == Some(crate::widgets::WidgetKind::Minimap);
                let quads: Vec<crate::widget_pass::WidgetQuad> = all.into_iter().filter(|q| !is_text(q) && !is_minimap(q)).collect();
                let items: Vec<crate::widgets::DrawItem> = (0..2)
                    .flat_map(|vp| tree.draw_items(vp))
                    .filter(|i| matches!(i.kind, crate::widgets::WidgetKind::Image | crate::widgets::WidgetKind::Sprite))
                    .collect();
                assert_eq!(quads.len(), items.len(), "one quad per Image or Sprite the pass lists");
                let (mut compared, mut rect_compared) = (0, 0);
                for (q, i) in quads.iter().zip(&items) {
                    assert_eq!((q.widget, q.rect, q.color), (i.handle, i.rect, i.color), "widget {}'s quad", i.handle);
                    let slot = i.handle as usize;
                    // The rects the capture holds moved after the boot: the reticle (30..47) sits where
                    // aiming put it, the ammo and health counters (56..62, 74..82, 96..100) are
                    // degenerate or NaN until their first update, and 216 is the tutorial's panel
                    // (INFERRED from its sibling 217 and its parent 212). 213 and 214 (the tutorial's info
                    // image and info line) are the capture's frame 0 of the open tween (`y1 == y2 == nY2 - 2`
                    // in `ShowInfoImage`); the port now finishes that tween, so they are placed after the
                    // capture. Every other rect is the capture's, bit for bit.
                    const PLACED_AFTER_BOOT: &[usize] = &[31, 32, 33, 35, 36, 37, 38, 43, 44, 45, 46, 56, 57, 60, 61, 62, 74, 75, 78, 79, 80, 81, 82, 96, 97, 98, 99, 100, 213, 214, 216];
                    if !PLACED_AFTER_BOOT.contains(&slot) {
                        assert_eq!(q.rect.map(f32::to_bits).to_vec(), rects[&slot], "slot {slot}'s rect against the capture");
                        rect_compared += 1;
                    }
                    if !HUD_STATE_SLOTS.contains(&slot) {
                        assert_eq!(q.color.map(f32::to_bits).to_vec(), colours[&slot], "slot {slot}'s colour against the capture");
                        compared += 1;
                    }
                }
                println!("[widget pass] {} quads: {rect_compared} rects and {compared} colours compared with the capture's", quads.len());
                assert!(rect_compared >= 10 && compared >= 1, "the capture has quads to compare");
                // The GUI checkers' posts have reached the HUD (`pump_gui_checkers`): the health
                // counter (slot 102, `MrxGuiHudHealthCounter.HandleHealthChangedEventNew`) shows the hero's
                // `Health` (100 of 100) as `100 * cur / max`, and the gun's ammo counters (slots 70,
                // 90..92, `MrxGuiHudAmmoCountersNew`) are blank because the hero carries no
                // `WeaponStatsStandIn` (the player's gun is a stand-in): the checker posts -1 for every
                // primary value, as the exe does for a character with no weapon. The layout's own
                // texts ("200", "5000") are gone.
                for (slot, text) in [(102, "100"), (70, " "), (90, " "), (91, " "), (92, " ")] {
                    assert_eq!(tree.get(slot).unwrap().text.as_ref().unwrap().text, text, "slot {slot}'s text after the checkers' posts");
                }
                // Text widget 102 (`english_20`): the layout of `0x00625780`, from the font's own advances.
                // The expected values are the exe's formula (`0x00625882`) written out here from the font's
                // glyph table, not read back from `text_quads`.
                // The counter is hidden at 100 % with no change (`HandleUpdateMain`, 2 s after its last update), as the
                // capture's rows for 94..102 hold it. A change of the boat's health brings it in over 0.15 s
                // (`HandleHealthChangedEventMain`, `_SetCounterVisible`); it goes back to 100 and the counter stays
                // 2 s with "100".
                let boat = h.hero_seat().expect("the hero sits in the boat").0;
                drop(h);
                host.borrow_mut().object_set_health(boat, 50.0);
                for _ in 0..6 {
                    pump_resident(&sh, &host, 1.0 / 60.0);
                }
                host.borrow_mut().object_revive(boat, 1.0);
                for _ in 0..12 {
                    pump_resident(&sh, &host, 1.0 / 60.0);
                }
                let h = host.borrow();
                let tree = h.widgets_ref();
                {
                    let item = tree.draw_items(1).into_iter().chain(tree.draw_items(0)).find(|i| i.handle == 102).expect("widget 102 is in the pass");
                    let t = tree.get(102).unwrap().text.as_ref().unwrap();
                    assert_eq!((t.text.as_str(), t.font.as_str()), ("100", "english_20"));
                    let container = assets.extract_container_typed(mercs2_formats::hash::pandemic_hash_m2("english_20"), mercs2_formats::types::TYPE_HASH_FONT).unwrap();
                    let font = mercs2_formats::font::parse_font(&container).unwrap();
                    let adv = |c: char| font.glyphs.iter().find(|g| g.code == c as u16).unwrap().advance as f32;
                    let aspect = tree.viewports().unwrap().aspect;
                    // `0x00622940`: the viewport's height over 480, the scale the widget took when it was fitted.
                    let lines = tree.viewports().unwrap().slots[0].bottom as f32 * f32::from_bits(0x3B08_8889);
                    let xs = aspect * lines * f32::from_bits(0x3F2A_AAAB);
                    let run = (adv('1') + adv('0') + adv('0')) * xs;
                    let x0 = match t.justification {
                        1 => (item.rect[2] - item.rect[0] - run) + item.rect[0],
                        2 => (item.rect[2] - item.rect[0] - run) * 0.5 + item.rect[0],
                        other => panic!("slot 102's justification {other}: the formula for it is not in the gate"),
                    };
                    let mut fonts = crate::widget_pass::AssetFonts(&mut assets, &mut cache);
                    let mut out = Vec::new();
                    crate::widget_pass::text_quads(&item, t, aspect, &mut fonts, &mut out).unwrap();
                    assert_eq!(out.len(), 3);
                    assert_eq!(out[0].rect[0].to_bits(), x0.to_bits(), "the first glyph's x");
                    assert_eq!(out[1].rect[0].to_bits(), (x0 + adv('1') * xs).to_bits(), "the second glyph's x");
                    assert_eq!(out[2].rect[0].to_bits(), (x0 + adv('1') * xs + adv('0') * xs).to_bits(), "the third glyph's x");
                    println!("[text layout] slot 102 \"100\": run {run}, first glyph x {x0}, rect {:?}", item.rect);
                }
            }

            // The releases the boot makes, against the same capture. `_SetupMasterLayouts`
            // (mrxguimanager.lua:329-332) dynamic_removes the four layouts once the GUI is built: they
            // live in `guilayouts_P000_Q3`, whose scripts then hold no reference, so they are destroyed
            // (none of the capture's script resources is one of them), and the HUD modules only their
            // DEPS held are released: state 3, flag `0x40`, no reference (`+0x12` = 0).
            for layout in ["MrxGuiHudLayout2", "MrxGuiBinocularsLayout", "MrxGuiSatelliteLayout", "MrxGuiPdaLayout"] {
                assert!(!sh.script_held(layout), "{layout} is destroyed");
            }
            for name in NEW_GAME_RELEASED_BY_THE_LAYOUTS {
                assert_eq!(
                    (sh.script_state(name), sh.script_released(name), sh.script_refs(name)),
                    (3, true, 0),
                    "{name}: state, released, references (the capture: 3, flag 0x40, 0)"
                );
            }

            // A destroyed layout loads again from scratch: a fresh env, its body run again.
            assert!(sh.eval::<bool>("return _MODULES.mrxguipdalayout == nil").unwrap(), "the destroyed layout's env left _MODULES");
            sh.exec("_MODULES.mrxguibase.LoadGUIFile('MrxGuiPdaLayout', function(m) mPdaAgain = m end)", "@reload").unwrap();
            for _ in 0..2 {
                sh.pump_scripts().unwrap();
            }
            let reloaded: bool = sh
                .eval("return mPdaAgain ~= nil and mPdaAgain == _MODULES.mrxguipdalayout and rawget(mPdaAgain, 'LocalWidgetList') ~= nil")
                .unwrap();
            assert!(reloaded, "the layout's body ran again in a new env");
            // Its block parsed again: the HUD and PDA layouts' DEPS both name the text buffer.
            assert_eq!(
                (sh.script_state("MrxGuiTextBuffer"), sh.script_refs("MrxGuiTextBuffer")),
                (5, 2),
                "its released DEPS child is held again and ready, its Init run under the layout's step"
            );

            // A tutorial (`MrxTutorialManager.DestroyTutorial`, mrxtutorialmanager.lua:166-171) and the
            // opening contract (`MrxTask.Cleanup`, mrxtask.lua:146-150): the only reference each holds is
            // its importer's edge (the capture: `wiftutorialboat` and `vzacon001` at `+0x12` = 1 before
            // the release, the tutorial at 3 after it), and their blocks stay held by their neighbours,
            // so the release runs `Deinit`, leaves them at 3 and destroys nothing.
            for (name, importer) in [("WifTutorialBoat", "mrxtutorialmanager"), ("VzaCon001", "mrxtask")] {
                assert_eq!((sh.script_state(name), sh.script_refs(name)), (5, 1), "{name} before its release");
                sh.exec(&format!("setfenv(function() dynamic_remove('{name}') end, _MODULES.{importer})()"), "@release").unwrap();
                assert_eq!((sh.script_state(name), sh.script_released(name), sh.script_refs(name)), (3, true, 0), "{name} released");
                assert!(sh.script_held(name), "{name} is not destroyed");
            }
            // The contract activated again (`MrxTask.Activate`, mrxtask.lua:288): the AddRef queues it,
            // and only its `Init` runs, in the env that kept its globals — the body's `iGate = 1`
            // (vzacon001.lua:26) does not run again.
            sh.exec("_MODULES.vzacon001.iGate = 7; mContract = nil", "@t").unwrap();
            sh.exec("setfenv(function() dynamic_import('VzaCon001', function(m) _G.mContract = m end) end, _MODULES.mrxtask)()", "@activate").unwrap();
            for _ in 0..2 {
                sh.pump_scripts().unwrap();
            }
            assert_eq!(sh.script_state("VzaCon001"), 5);
            let kept: (bool, bool, String) = sh.eval("return mContract ~= nil, mContract == _MODULES.vzacon001, tostring(_MODULES.vzacon001.iGate)").unwrap();
            assert_eq!(kept, (true, true, "7".to_string()), "the contract came back in its own env with its globals as the Deinit left them");
        }

        /// The capture's script resources at state 3 with flag `0x40` and no reference that the four
        /// HUD layouts' DEPS alone held (`20261103_new-game-first-mission-start.dmp`, vtable
        /// `0x00BB4498`, `+0x44`, `+0x0C..+0x12`). The fifteenth, `wiftutorialboat`, is released by
        /// `MrxTutorialManager.DestroyTutorial`.
        const NEW_GAME_RELEASED_BY_THE_LAYOUTS: [&str; 14] = [
            "mrxguitextbuffer",
            "mrxguisniperscope",
            "mrxguibinoculars",
            "mrxguihuddamageindicator",
            "mrxguihudradar",
            "mrxguihudvehicledisguise",
            "mrxguihudfactionbuffer",
            "mrxguihudresourcecounter",
            "mrxguihudmelee",
            "mrxguihudobjectivetray",
            "mrxguihudsupportmenu",
            "mrxguihudhealthcounter",
            "mrxguihudammocountersnew",
            "mrxguihudreticle",
        ];

        /// The models awake around the new-game start (the boot flow above, then
        /// [`crate::game_world::StreamingWorld::wanted_models`]), loaded as the asset thread loads them
        /// (`load_model_by_hash`): every draw whose pixel shader samples a slot-1 texture its material
        /// names has that texture loaded. Prints the textures the scene uploads for them
        /// (`Scene::load_model` uploads each model's own) and the bytes `render::make_bc_view` writes,
        /// with slot 1 and with only the diffuse and normal maps the loaders read before.
        #[test]
        fn the_new_game_starts_models_load_their_slot_1_textures() {
            use std::collections::{BTreeMap, BTreeSet};
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);
            let (sh, level) = shipped_scripts(&host);
            host.borrow_mut().set_boot_context("chris");
            boot_as(&sh, &host, &sw, "chris", &level);
            assert!(host.borrow().world_load_complete, "the new-game boot did not complete");
            let hero = host.borrow().hero_position().expect("the boot spawned the hero");
            let models = sw.borrow().wanted_models().unwrap_or_else(|e| panic!("{e}"));
            assert!(models.len() > 20, "{} models awake around the start", models.len());

            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let samplers = crate::render::pixel_samplers(std::path::Path::new(&path)).unwrap_or_else(|e| panic!("{e}"));
            let mut w = crate::worldutil::schema_wire_tests::retail::open_vz_wad();
            let bytes = |td: &mercs2_formats::texture::TextureData| crate::render::bc_upload(td).map_or(0, |u| u.bytes());
            let (mut before, mut after, mut before_bytes, mut after_bytes, mut unuploadable) = (0usize, 0usize, 0usize, 0usize, 0usize);
            let (mut distinct_before, mut distinct_after) = (BTreeSet::new(), BTreeSet::new());
            let mut roles: BTreeMap<String, usize> = BTreeMap::new();
            let mut with_slot1 = Vec::new();
            for &hash in &models {
                let (m, _, _) = crate::game_world::load_model_by_hash(&mut w, hash).unwrap_or_else(|e| panic!("model 0x{hash:08X} does not load: {e}"));
                let old: BTreeSet<u32> = m.draws.iter().flat_map(|d| [d.diffuse, d.normal]).flatten().collect();
                assert!(old.iter().all(|h| m.textures.contains_key(h)), "model 0x{hash:08X}: a diffuse or normal map is missing");
                before += old.len();
                before_bytes += old.iter().map(|h| bytes(&m.textures[h])).sum::<usize>();
                after += m.textures.len();
                after_bytes += m.textures.values().map(bytes).sum::<usize>();
                unuploadable += m.textures.values().filter(|td| crate::render::bc_upload(td).is_none()).count();
                distinct_before.extend(old);
                distinct_after.extend(m.textures.keys().copied());
                let mut model_slot1 = false;
                for d in &m.draws {
                    let s = crate::render::material_slots(d, &samplers).unwrap_or_else(|e| panic!("model 0x{hash:08X}: {e}"));
                    if let Some(h) = s.slot1 {
                        assert!(m.textures.contains_key(&h), "model 0x{hash:08X}: slot-1 texture 0x{h:08X} is not loaded");
                        *roles.entry(format!("{:?}", s.slot1_role)).or_default() += 1;
                        model_slot1 = true;
                    }
                }
                if model_slot1 {
                    with_slot1.push(hash);
                }
            }
            println!(
                "[slot1] hero at {hero:?}: {} models ({with_slot1:08X?} with a slot-1 draw); textures uploaded {before} -> {after} \
                 ({} -> {} distinct), bytes {before_bytes} -> {after_bytes}, {unuploadable} not uploadable; slot-1 draws by role {roles:?}",
                models.len(),
                distinct_before.len(),
                distinct_after.len(),
            );
            assert!(after > before, "no model gained a texture");
            assert!(roles.get("Specular").copied().unwrap_or(0) > 0, "{roles:?}");
        }

        /// A REAL retail save, parsed: the vendored chris 0%-completion (pre-PMC-takeover) profile.
        ///
        /// Read from the actual `.profile` rather than reconstructed, so this is the whole save — flow
        /// keys, transit blob and all — not just the parts a log happens to print. The same save is
        /// visible in `game-files/pmc_blackbox-chris-save-0-percent-pre-pmc-takeover.log`, and the two
        /// agree on every field the capture shows:
        ///
        /// ```text
        /// [lua] Culling binding "Start"        @mrxmissionflow:1079   -> flow_chain ["Start", "VzaCon001"]
        /// [lua] Culling binding "VzaCon001"    @mrxmissionflow:1079
        /// [lua] -- sSelectedMission = PmcCon001                       -> active_missions ["PmcCon001"]
        /// [lua]   ----=== # ... save data: 250  @mrxlayermanager:560  -> 250 layers
        /// [lua] SetSystemEnabled( false, nil, nil  @mrxtransit:418    -> transit_enabled false
        /// ```
        fn retail_resume_save() -> BootSaveState {
            fixture_save("Chris Jacobs_6A499ED6.profile")
        }

        /// **The RESUME counterpart to [`boot_flow_against_a_populated_world`].**
        ///
        /// That test drives the NEW-GAME branch (`Pg.LoadGame` false → `VzaCon001_Start1`). Every retail
        /// capture we have is a save RESUME, so this is the like-for-like: same populated world, but with
        /// a save installed so `xQ!L.LoadSingleton` takes a resume branch.
        ///
        /// The save is measured from the chris 0% capture ([`retail_resume_save`]) rather than invented. That
        /// capture is a **mid-contract VzaCon001** save (`tRetryLocations = {"PmcCon001_Start1"}`), so it is a
        /// PRE-PMC resume: the master script must spawn the hero at the contract CHECKPOINT marker, NOT at
        /// `Pmc_Entry1` (the sea-level HQ entrance — landing there drops a pre-PMC hero in the water). The
        /// post-PMC / hub resume that DOES reach `Pmc_Entry1` is covered by
        /// [`new_game_and_resume_take_different_boot_branches`].
        ///
        /// The static layers' `LandingZone` rows are what `MrxTransit.Reset` needs: it bails when
        /// `Pg.GetAllLandingZones` is empty, leaving `_tLandingZones = false` for `SaveSingleton` to
        /// iterate. With the pads loaded, `Reset` completes exactly as all three retail captures show it
        /// doing (each reaches `@mrxtransit:563`, past the population loop).
        #[test]
        fn boot_flow_resume_against_a_populated_world() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);

            // THE difference from the new-game test: a save is installed, so `Pg.LoadGame` answers true.
            let save = retail_resume_save();
            let text = mercs2_formats::save_write::unpack_save_blob(&save.packed).expect("the save's packed text unpacks");
            let save_zone_count = mercs2_formats::save::parse_save_state(&String::from_utf8_lossy(&text))
                .expect("the save's payload decodes")
                .transit_zones
                .len();
            host.borrow_mut().set_boot_save_state(Some(save));

            let (sh, level) = shipped_scripts(&host);
            host.borrow_mut().set_boot_context("chris");
            boot_as(&sh, &host, &sw, "chris", &level);

            // The mid-contract resume branch was taken. `xQ!L.LoadSingleton` (`:645-652`) picks the save's
            // `tRetryLocations` checkpoint marker when the save carries them, rather than
            // `{"Pmc_Entry1", "Pmc_Entry2"}` (a hub save) or `VzaCon001_Start1` (a new game).
            let marker: Option<String> = sh
                .exec(
                    "__resume_marker = _MODULES.mrxplayer and _MODULES.mrxplayer._tSpawnLocations and _MODULES.mrxplayer._tSpawnLocations[1]",
                    "@probe",
                )
                .ok()
                .and_then(|()| sh.lua().globals().get::<Option<String>>("__resume_marker").ok().flatten());
            assert_eq!(
                marker.as_deref(),
                Some("PmcCon001_Start1"),
                "a mid-contract (pre-PMC) resume must spawn at the save's tRetryLocations checkpoint marker"
            );
            assert_ne!(
                marker.as_deref(),
                Some("Pmc_Entry1"),
                "a pre-PMC resume must NOT take the PMC HQ-entrance path — that is the Y=0 sea-level marker \
                 that drops the hero in the water"
            );

            // `MrxTransit.Reset` completed, so the shipped `SaveSingleton` bug cannot fire. Asserted
            // through the Lua rather than our own index: what matters is what the SCRIPT ended up with.
            let zones: Option<i64> = sh
                .exec(
                    "__zone_count = 0\n\
                     local t = _MODULES.mrxtransit\n\
                     if t and type(t._tLandingZones) == \"table\" then\n\
                     for _ in pairs(t._tLandingZones) do __zone_count = __zone_count + 1 end\n\
                     end",
                    "@probe",
                )
                .ok()
                .and_then(|()| sh.lua().globals().get::<Option<i64>>("__zone_count").ok().flatten());
            assert_eq!(
                zones,
                Some(23),
                "MrxTransit.Reset must populate all 23 authored zones (22 affiliated + the zone-6 bFake \
                 pad); see worldutil's retail_capture_corroborates_the_authored_landing_zone_set"
            );

            // THE SAVE'S TRANSIT BLOB REACHED THE SCRIPT. Handed an empty `tTransitData`, a resumed
            // game would come back with every zone at its `Reset` default. The save carries all 23;
            // `MrxTransit.LoadSingleton` must have applied them.
            assert_eq!(save_zone_count, 23, "the vendored save carries the full authored zone set");
            let restored: Option<i64> = sh
                .exec(
                    "__restored = 0\n\
                     local t = _MODULES.mrxtransit\n\
                     if t and type(t._tLandingZones) == \"table\" then\n\
                     for _, z in pairs(t._tLandingZones) do\n\
                     if z.bEnabled ~= nil then __restored = __restored + 1 end\n\
                     end end",
                    "@probe",
                )
                .ok()
                .and_then(|()| sh.lua().globals().get::<Option<i64>>("__restored").ok().flatten());
            assert_eq!(
                restored,
                Some(23),
                "every zone in the save's tTransitData must land on `_tLandingZones`; an empty blob \
                 leaves them at the Reset default and this reads 0"
            );

            let lines = host.borrow().lua_log_lines;
            println!("[boot] populated-world RESUME: {lines} `[lua]` lines, spawn {marker:?}");
            assert!(lines > 1_000, "a real resume runs the game's Lua deep; got {lines} `[lua]` lines");
        }

        /// `VzaCon001`'s boat gate arms against a REAL guid, through the real binding, and fires when the
        /// boat is awake.
        ///
        /// This is the acceptance test for the name-index path. `VzaCon001.StandardSetup`
        /// (`vz/vzacon001.lua:66-119`) does `Event.ObjectHibernation(Pg.GetGuidByName(...), "a")` and
        /// waits; with the boat resolving to nil the boot parks there forever. The boat is placed by the
        /// `Vz_State_VzaCon001` layer (block 179), and its name resolves once that layer is loaded.
        #[test]
        fn vzacon001_boat_gate_arms_against_a_real_guid() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);
            assert_eq!(host.borrow_mut().guid_by_name("VzaCon001_StartingBoat"), 0, "no layer loaded: no name");
            host.borrow().guids().borrow_mut().request_layer(
                mercs2_core::LayerOp::Load,
                pandemic_hash_m2("Vz_State_VzaCon001"),
                true,
            );
            sw.borrow_mut().apply_layer_ops().unwrap_or_else(|e| panic!("{e}"));

            // The binding — not the index — must answer. This is the path `vzacon001.lua` actually takes.
            let guid = host.borrow_mut().guid_by_name("VzaCon001_StartingBoat");
            assert_eq!(guid, 0x000B_378F, "Pg.GetGuidByName resolves the boat's placed key once its layer is loaded");

            let sh = resident_script_host(host.clone())
                .expect("the resident script host starts over the vendored Lua corpus");

            // Through Lua, as a lightuserdata guid, and reaching the same object: the boat answers
            // `Object.GetPosition` at its authored spot, so the gate is arming on a real world object rather
            // than on a handle that merely happens to be non-nil.
            let (x, y, z): (f32, f32, f32) = sh
                .eval(
                    "local u = Pg.GetGuidByName(\"VzaCon001_StartingBoat\")\n\
                     assert(u ~= nil, \"boat guid is nil in Lua\")\n\
                     assert(type(u) == \"userdata\", \"guids reach shipped scripts as userdata\")\n\
                     return Object.GetPosition(u)",
                )
                .expect("the boat resolves and is positionable through the shipped binding surface");
            assert!(
                (x - -1726.98).abs() < 1.0 && (y - -36.35).abs() < 1.0 && (z - 2068.80).abs() < 1.0,
                "the boat's authored block-179 position; got ({x}, {y}, {z})"
            );

            // And the gate itself. This is `vzacon001.lua:120` verbatim in shape —
            // `Event.Create(Event.ObjectHibernation, {uBoat, "a"}, _PutPlayersInBoat, {uBoat})`, which
            // must be handed a real `uBoat`. `Event` is a global namespace, not an importable module.
            sh.exec(
                "local uBoat = Pg.GetGuidByName(\"VzaCon001_StartingBoat\")\n\
                 _hEvent = Event.Create(Event.ObjectHibernation, {uBoat, \"a\"}, function() _woke = true end, {uBoat})",
                "@boatgate",
            )
            .expect("Event.Create arms ObjectHibernation on the boat guid");
            assert!(
                sh.eval::<bool>("return _hEvent ~= nil").unwrap(),
                "Event.Create must hand back a handle — the mission holds it to cancel the gate later"
            );

            // Asleep: the polled condition holds off.
            pump_resident(&sh, &host, 0.1);
            assert!(sh.eval::<bool>("return _woke == nil").unwrap(), "the boat is asleep: the gate waits");
            // The hibernation grid wakes it with a viewer at the boat; the next poll fires the gate.
            for _ in 0..16 {
                sw.borrow_mut().step_headless([x, y, z]).unwrap_or_else(|e| panic!("{e}"));
            }
            assert_eq!(host.borrow().guids().borrow().state(0x000B_378F), Some(2), "the boat activated");
            pump_resident(&sh, &host, 0.1);
            assert!(sh.eval::<bool>("return _woke == true").unwrap(), "the awake boat fires the gate");
        }

        /// The first named template (by key) whose `HibernationControl` Flags bit is `flags` and whose
        /// `Model`, with the archive that would serve it, passes `model`.
        fn named_template_with_hc_flags(
            flags: bool,
            model: impl Fn(&crate::wad::Wad, Option<u32>) -> bool,
        ) -> (u32, String) {
            let path = crate::worldutil::schema_wire_tests::retail::vz_wad_path();
            let mut assets = crate::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
            let t = crate::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
            let w = crate::wad::open(&path).unwrap_or_else(|e| panic!("{e}"));
            t.names
                .iter()
                .filter(|(k, _)| t.hibernation.get(k).is_some_and(|h| h.flags == flags))
                .filter(|(k, _)| model(&w, t.models.get(k).copied()))
                .min_by_key(|(k, _)| *k)
                .cloned()
                .unwrap_or_else(|| panic!("no named template with HibernationControl Flags = {flags} and that model"))
        }

        /// A `Model` the archive carries.
        fn model_ships(w: &crate::wad::Wad, model: Option<u32>) -> bool {
            model.is_some_and(|m| crate::wad::has_model(w, m))
        }

        /// A ground that answers one height everywhere (the lent reader's shape, without a Havok world).
        struct FlatGround(f32);
        impl GroundRead for FlatGround {
            fn surface_height(&self, _x: f32, _z: f32) -> Result<f32, String> {
                Ok(self.0)
            }
            fn owner_links(&self, _guid: u32) -> Option<usize> {
                None
            }
            fn owners_in_box(&self, _lo: [f32; 3], _hi: [f32; 3]) -> Result<Vec<(u32, i32)>, String> {
                Ok(Vec::new())
            }
        }

        /// `Pg.SpawnFromCamera` (`0x5D6010`) and `Pg.FindPointFromCamera` (`0x5D68E0`) on a camera pose, with the ground
        /// lent for the call: the cargo lands at the camera's eye + forward XZ · distance, at the ground's height + altitude,
        /// and returns a live guid. Without a lent ground, or without a published pose, the call answers nil.
        #[test]
        fn pg_spawn_from_camera_lands_on_the_lent_ground_at_the_camera_point() {
            use crate::projection::CameraPose;
            use mercs2_core::glam::{Quat, Vec3};
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);
            let at = [100.0f32, 0.0, 100.0];
            sw.borrow_mut().step_headless(at).unwrap_or_else(|e| panic!("{e}"));
            let sh = resident_script_host(host.clone()).expect("the resident script host starts");
            let (plain, plain_name) = named_template_with_hc_flags(false, model_ships);
            let name = format!("{plain_name:?}");

            // Eye at (100, 50, 100) looking down +Z: the point is (100, 100 + 10); ground 7 + altitude 1.
            let eye = [100.0f32, 50.0, 100.0];
            host.borrow_mut().set_camera_pose(0, Some(CameraPose { pos: eye, quat: [0.0, 0.0, 0.0, 1.0] })).unwrap_or_else(|e| panic!("{e}"));

            // No ground lent: nil, no object.
            assert!(sh.eval::<bool>(&format!("return Pg.SpawnFromCamera({name}, 10, 1) == nil")).unwrap(), "no ground lent, no object");

            let ground = FlatGround(7.0);
            let key = GameScriptHost::lend_ground(&host, &ground, || {
                sh.eval::<mercs2_script::Guid>(&format!("return Pg.SpawnFromCamera({name}, 10, 1)")).unwrap_or_else(|e| panic!("{e}"))
            });
            assert!(key.is_some(), "a spawn with the ground lent returns a guid");
            let key = u32::try_from(key.raw()).unwrap();
            let row = host.borrow().guids().borrow().scene(key).copied().expect("a SceneObject row");
            assert_eq!(row.template, plain, "the named template");
            assert!(row.pos[0] == 100.0 && row.pos[1] == 8.0 && row.pos[2] == 110.0, "eye + forward·10 at ground 7 + altitude 1: {:?}", row.pos);
            assert_eq!(row.quat, [0.0, 0.0, 0.0, 1.0], "the spawn transform's identity rotation");

            // FindPointFromCamera on the same pose and ground: the same point (no sweep: radius defaults to -1).
            let (x, y, z) = GameScriptHost::lend_ground(&host, &ground, || {
                sh.eval::<(f32, f32, f32)>("return Pg.FindPointFromCamera(10, 1)").unwrap_or_else(|e| panic!("{e}"))
            });
            assert!((x, y, z) == (100.0, 8.0, 110.0), "FindPoint at the same point: {:?}", (x, y, z));

            // A quaternion of 90 degrees of yaw about +Y: forward +Z turns to +X.
            let yaw = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2).to_array();
            host.borrow_mut().set_camera_pose(0, Some(CameraPose { pos: eye, quat: yaw })).unwrap_or_else(|e| panic!("{e}"));
            let (x, _, z) = GameScriptHost::lend_ground(&host, &ground, || {
                sh.eval::<(f32, f32, f32)>("return Pg.FindPointFromCamera(10, 1)").unwrap_or_else(|e| panic!("{e}"))
            });
            assert!((x - 110.0).abs() < 1e-4 && (z - 100.0).abs() < 1e-4, "yaw 90 degrees: forward +X: ({x}, {z})");

            // Looking straight down: the horizontal forward is zero and reads as +X (the 0x5D6010 fix-up).
            let down = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2).to_array();
            let (x, z) = camera_ground_point(&CameraPose { pos: eye, quat: down }, 10.0);
            assert!((x - 110.0).abs() < 1e-4 && (z - 100.0).abs() < 1e-4, "straight down reads +X: ({x}, {z}) {:?}", Vec3::Z);
        }

        /// `Pg.Spawn` registers the entity inside the call (`hibernation_grid.md` §6 "Runtime spawns"):
        /// a runtime key, a SceneObject row of its template with the yaw quaternion, and, with a viewer
        /// in range, an activation that has completed when the call returns. Out of range it sleeps —
        /// or, for a template with `HibernationControl` Flags, is removed and the call returns nil with
        /// its key still consumed. A SetPosition next to the viewer re-cells it, and the grid wakes it.
        #[test]
        fn pg_spawn_registers_and_activates_inside_the_call() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);
            let at = [100.0f32, 0.0, 100.0];
            sw.borrow_mut().step_headless(at).unwrap_or_else(|e| panic!("{e}"));
            let sh = resident_script_host(host.clone()).expect("the resident script host starts");
            let (plain, plain_name) = named_template_with_hc_flags(false, model_ships);
            let (flagged, flagged_name) = named_template_with_hc_flags(true, |_, _| true);
            println!("[spawn] HC Flags clear: 0x{plain:08X} {plain_name:?}; set: 0x{flagged:08X} {flagged_name:?}");
            let lua_name = |n: &str| format!("{n:?}");

            // In range: awake when the call returns.
            let near: mercs2_script::Guid = sh
                .eval(&format!("return Pg.Spawn({}, {}, {}, {}, 90, false, true)", lua_name(&plain_name), at[0], at[1], at[2]))
                .unwrap();
            let key = u32::try_from(near.raw()).unwrap();
            assert_eq!(key & 0xF000_0000, mercs2_core::RUNTIME_KEY_BASE, "a runtime key");
            let row = host.borrow().guids().borrow().scene(key).copied().expect("a SceneObject row");
            assert_eq!((row.template, row.state), (plain, 2), "its template's row, awake on return");
            let h = std::f32::consts::FRAC_PI_4;
            assert!((row.quat[1] - h.sin()).abs() < 1e-6 && (row.quat[3] - h.cos()).abs() < 1e-6, "90 degrees of yaw: {:?}", row.quat);
            sh.lua().globals().set("__near", near).unwrap();
            assert!(sh.eval::<bool>("return Object.IsAwake(__near)").unwrap());

            // Out of range, no Flags: registered and asleep.
            let far = [at[0] + 3000.0, at[1], at[2]];
            let asleep: mercs2_script::Guid = sh
                .eval(&format!("return Pg.Spawn({}, {}, {}, {})", lua_name(&plain_name), far[0], far[1], far[2]))
                .unwrap();
            sh.lua().globals().set("__far", asleep).unwrap();
            assert!(asleep.is_some() && sh.eval::<bool>("return Object.IsHibernated(__far)").unwrap(), "asleep out of range");

            // Out of range, Flags: removed, nil, the key consumed.
            let before = host.borrow().guids().borrow_mut().mint_runtime();
            assert!(sh
                .eval::<bool>(&format!("return Pg.Spawn({}, {}, {}, {}) == nil", lua_name(&flagged_name), far[0], far[1], far[2]))
                .unwrap());
            assert_eq!(host.borrow().guids().borrow_mut().mint_runtime(), before + 2, "the failed spawn took a key");
            assert!(host.borrow().guids().borrow().scene(before + 1).is_none(), "and left no row");

            // Moved next to the viewer, the asleep one wakes through the grid.
            sh.exec(&format!("Object.SetPosition(__far, {}, {}, {})", at[0], at[1], at[2]), "@move").unwrap();
            for _ in 0..4 {
                sw.borrow_mut().step_headless(at).unwrap_or_else(|e| panic!("{e}"));
            }
            assert!(sh.eval::<bool>("return Object.IsAwake(__far)").unwrap(), "re-celled next to the viewer, it activates");
        }

        /// A template whose `Model` no archive carries (`box`, whose `0xEFCBBD98` has no ASET row and no
        /// chunk) keeps its entity asleep in range: the model request fails, so the activation that began
        /// inside `Pg.Spawn` is cancelled and the row stays, its guid still returned.
        #[test]
        fn pg_spawn_of_a_model_no_archive_carries_stays_asleep() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);
            let at = [100.0f32, 0.0, 100.0];
            sw.borrow_mut().step_headless(at).unwrap_or_else(|e| panic!("{e}"));
            let sh = resident_script_host(host.clone()).expect("the resident script host starts");
            let (template, name) = named_template_with_hc_flags(false, |w, m| m.is_some_and(|m| m != 0 && !crate::wad::has_model(w, m)));
            let guid: mercs2_script::Guid = sh
                .eval(&format!("return Pg.Spawn({name:?}, {}, {}, {})", at[0], at[1], at[2]))
                .unwrap();
            let key = u32::try_from(guid.raw()).unwrap();
            let row = host.borrow().guids().borrow().scene(key).copied().expect("a SceneObject row");
            assert_eq!((row.template, row.state), (template, 0), "{name}: its row, asleep on return");
        }

        /// A `Model` of 0 is no model, not a missing one: the ModelName activation requests nothing for
        /// it (`0x669633`), so the entity activates in range with nothing to draw.
        #[test]
        fn pg_spawn_of_a_model_of_zero_activates() {
            let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
            let (sw, _) = retail_world(&host);
            let at = [100.0f32, 0.0, 100.0];
            sw.borrow_mut().step_headless(at).unwrap_or_else(|e| panic!("{e}"));
            let sh = resident_script_host(host.clone()).expect("the resident script host starts");
            let (template, name) = named_template_with_hc_flags(false, |_, m| m == Some(0));
            let guid: mercs2_script::Guid = sh
                .eval(&format!("return Pg.Spawn({name:?}, {}, {}, {})", at[0], at[1], at[2]))
                .unwrap();
            let key = u32::try_from(guid.raw()).unwrap();
            let row = host.borrow().guids().borrow().scene(key).copied().expect("a SceneObject row");
            assert_eq!((row.template, row.state), (template, 2), "{name}: awake on return");
        }

        /// GAP-2 regression, second half: `CreatePlayerCharacter → AttachToCharacter` possesses the
        /// `Pg.Spawn`'d hero guid (what `Player.GetPrimaryCharacter` returns), so it must carry the
        /// identity label too; an ambient spawn carries none.
        #[test]
        fn the_spawned_hero_carries_its_identity_label() {
            let spawn = |name: &str| mercs2_script::SpawnArgs {
                template: mercs2_script::SpawnTemplate::Name(name.into()),
                pos: [1.0, 0.0, 2.0],
                yaw: 0.0,
                remove_alpha_animation: false,
                net: false,
                collision_source: 0,
            };
            for (hero, label) in [("mattias", "mattias"), ("chris", "chris"), ("jen", "jennifer")] {
                let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
                let _world = retail_world(&host);
                host.borrow_mut().set_boot_context(hero);
                let pre = host.borrow().hero_key();
                let spawned = host.borrow_mut().pg_spawn(&spawn(hero)).unwrap_or_else(|e| panic!("{e}"));
                assert_ne!(spawned, 0, "{hero} is a template");
                assert_ne!(spawned, pre, "the spawned hero gets a distinct runtime key");
                assert!(host.borrow().object_has_label(spawned, label), "{hero}: the SPAWNED guid must carry {label}");
                let civ = host.borrow_mut().pg_spawn(&spawn("VZ Soldier")).unwrap_or_else(|e| panic!("{e}"));
                assert!(civ != 0 && !host.borrow().object_has_label(civ, label), "no fabricated identity on an ambient actor");
            }
        }

        /// **The regression this whole change exists for.** New Game and Continue must take DIFFERENT boot
        /// branches in `xQ!L.LoadSingleton`, and therefore start the hero at different markers:
        ///
        /// * new game → `VzaCon001_Start1` — the opening contract, before the player owns the PMC
        /// * resuming → `Pmc_Entry1` — the PMC HQ entrance
        ///
        /// Previously BOTH landed in the PMC interior, because the boot chunk called
        /// `MrxPlayer.SetSpawnLocations({"<contract>_Start1"})` right after the master script had already
        /// decided, overwriting the answer. Asserting on `MrxPlayer._tSpawnLocations` pins the master
        /// script's decision itself, upstream of any world/marker resolution.
        /// Needs the retail vz.wad — see the world-data note inside.
        #[test]
        fn new_game_and_resume_take_different_boot_branches() {
            // The boot needs the world: the spawn markers and the PMC portals the RESUME branch resolves
            // by name (`WifPmcInterior._EnablePortals`, `vz/wifpmcinterior.lua:1000-1006`, indexes
            // `_tPortals[uGuid]` unguarded) arrive with the layers the scripts request, read from the
            // archive.
            // The marker name the master script settled on, for a given boot save state.
            let spawn_marker_for = |save: Option<BootSaveState>| -> String {
                let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
                let (sw, _) = retail_world(&host);
                host.borrow_mut().set_boot_save_state(save);
                let (sh, level) = shipped_scripts(&host);
                host.borrow_mut().set_boot_context("mattias");
                boot_as(&sh, &host, &sw, "mattias", &level);
                sh.exec(
                    "__test_marker = _MODULES.mrxplayer and _MODULES.mrxplayer._tSpawnLocations and _MODULES.mrxplayer._tSpawnLocations[1]",
                    "@probe",
                )
                .expect("the spawn-marker probe runs");
                sh.lua()
                    .globals()
                    .get::<Option<String>>("__test_marker")
                    .expect("read __test_marker")
                    .expect("the master script set MrxPlayer._tSpawnLocations[1]")
            };

            let new_game = spawn_marker_for(None);
            // POST-PMC / hub resume (Jen, after the takeover): no retry locations, so the PMC HQ entrance.
            let resumed_hub = spawn_marker_for(Some(fixture_save("auto_6A447BF8.profile")));
            // PRE-PMC / mid-contract resume (Chris, before the takeover): the save's checkpoint marker,
            // NOT Pmc_Entry1. This is the case the water-spawn bug lived in.
            let resumed_midcontract = spawn_marker_for(Some(fixture_save("Chris Jacobs_6A499ED6.profile")));

            println!(
                "[boot-branch] new game -> {new_game}   resume(hub) -> {resumed_hub}   \
                 resume(mid-contract) -> {resumed_midcontract}"
            );
            assert_eq!(
                new_game, "VzaCon001_Start1",
                "a NEW GAME must start at the opening contract (vz/xQ!L.lua:665-670 + \
                 wifmissiondata.lua:766), not inside the PMC the player does not own yet"
            );
            assert_eq!(
                resumed_hub, "Pmc_Entry1",
                "RESUMING a hub save (no tRetryLocations) must start at the PMC HQ entrance (vz/xQ!L.lua:650-652)"
            );
            assert_eq!(
                resumed_midcontract, "PmcCon001_Start1",
                "RESUMING a mid-contract save must start at its tRetryLocations checkpoint (vz/xQ!L.lua:645-648)"
            );
            assert_ne!(
                resumed_midcontract, "Pmc_Entry1",
                "a pre-PMC resume must NOT be diverted to the PMC HQ entrance"
            );
            assert_ne!(new_game, resumed_hub, "the new-game and hub-resume branches must not collapse into one");
        }

        /// The boot ends where retail put the hero. Each retail capture below started the game the way
        /// its row says, and its hibernation viewer 0 (`0x0179C800`, the local hero) read back, by
        /// `mercs2_probe dump-read <capture> 0x0179C800 12`:
        ///
        /// | capture | start | viewer 0 |
        /// |---|---|---|
        /// | `ada55455_disc/pmc` | load `auto_6A447BF8` (Jen) | (3794.0427, 450.8080, -3911.0322) |
        /// | `23fe7f38_cracked-cruise/pmc` | load `auto_6A0BE454` (Mattias) | (3794.0427, 450.8080, -3911.0322) |
        /// | `updated-chris-exports/20261103_new-game-first-mission-start` | New Game | (-1726.968, -36.360, 2068.791) |
        ///
        /// A loaded hub save ends in the PMC interior: the boot spawns the hero at `Pmc_Entry1`, and the
        /// HQ flow's `MrxUtil._TeleportHero` moves it inside. A New Game ends seated in the opening boat:
        /// the hero is at the origin of placed key `0x000B378F` (`dump-entity`: 4 SeatLinks, 8
        /// EntranceLinks, a PhysicsActor). The boot's answer for the loop,
        /// [`GameScriptHost::hero_position`], must be that place.
        ///
        /// The tolerance is 0.1 m because the captures were taken after the game had run on: the HQ
        /// teleport puts the hero at Y 450.7505 (`MrxUtil._TeleportHero: Teleporting to
        /// 3794.043,450.7505,-3911.032` in both the retail `pmc_bb` trace and this boot), and retail's
        /// character then settles 0.057 m higher onto the interior floor.
        ///
        /// The scripts are the ones `vz.wad` ships, each module's LuaQ chunk read out of the archive
        /// ([`level_script_host`], no auto-stub layer) and the master script loaded under the level's
        /// name. The archive is mounted alone, so no patch beside it changes what runs.
        #[test]
        fn the_boot_ends_where_retail_put_the_hero() {
            let failures = boot_ends(&|host| shipped_scripts(&host));
            assert!(failures.is_empty(), "{failures:#?}");
        }

        /// Boot each start of [`the_boot_ends_where_retail_put_the_hero`] on the script host and master
        /// module `scripts` gives, and report the starts that end somewhere else.
        fn boot_ends(scripts: &dyn Fn(Rc<RefCell<GameScriptHost>>) -> (ScriptHost, String)) -> Vec<String> {
            const PMC_INTERIOR: [f32; 3] = [3794.0427, 450.8080, -3911.0322];
            const OPENING_BOAT: [f32; 3] = [-1726.968, -36.360, 2068.791];
            let mut failures = Vec::new();
            for (file, hero, retail) in [
                (None, "mattias", OPENING_BOAT),
                (Some("auto_6A447BF8.profile"), "jen", PMC_INTERIOR),
                (Some("auto_6A0BE454.profile"), "mattias", PMC_INTERIOR),
            ] {
                let start = file.unwrap_or("New Game");
                let save = file.map(fixture_save);
                let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
                let world = Rc::new(RefCell::new(World::new()));
                host.borrow_mut().attach_world(world);
                let (sw, _) = retail_world(&host);
                host.borrow_mut().set_boot_save_state(save);
                let (sh, master) = scripts(host.clone());
                host.borrow_mut().set_boot_context(hero);
                boot_as(&sh, &host, &sw, hero, &master);
                let boot = host.borrow().hero_position();
                let seat = host.borrow().hero_seat().map(|(vehicle, seat)| (vehicle, seat.to_string()));
                println!("[hero] {start}: boot {boot:?} seat {seat:?}, retail {retail:?}");
                let near = |p: [f32; 3]| p.iter().zip(retail).all(|(a, b)| (a - b).abs() < 0.1);
                if !boot.is_some_and(near) {
                    failures.push(format!("{start}: the boot places the hero at {boot:?}, retail at {retail:?}"));
                }
            }
            failures
        }
    }

    /// A host with a `HavokGame`'s class lists attached, and the lists' handle.
    fn fast_collect_host() -> (GameScriptHost, crate::havok::SharedClassLists) {
        let game = crate::havok::HavokGame::default();
        let lists = game.links.class_lists();
        let mut host = GameScriptHost::new("vz");
        host.attach_class_lists(lists.clone());
        (host, lists)
    }

    /// The physics owner `guid` of class `class`, turned on in `lists` (`0x4301A0`: at the tail unless it is there).
    fn fast_collect_on(lists: &crate::havok::SharedClassLists, guid: u32, class: i32) {
        lists.borrow_mut().on(&fast_collect_owner(guid, class));
    }

    fn fast_collect_owner(guid: u32, class: i32) -> mercs2_physics::hkp::buoyancy::LinkOwner {
        mercs2_physics::hkp::buoyancy::LinkOwner { guid, type_id: class, flag_15: false, uncrushable: None }
    }

    /// Gives `guid` a place: the RuntimeSceneObject record `position_of` reads when no entity is bound to it.
    fn fast_collect_place(host: &GameScriptHost, guid: u32, pos: [f32; 3]) {
        let record = mercs2_core::RuntimeSceneObject {
            pos,
            stamp: 0,
            quat: [0.0, 0.0, 0.0, 1.0],
            wake_radius: 0,
            model_instance: 0,
            render_object: 0,
            render_countdown: 0,
        };
        host.guids.borrow_mut().insert_runtime_scene(guid, record);
    }

    /// `Pg.FastCollect*`'s search from the origin: the host's `objects_of_class_in_sphere`.
    fn fast_collect_search(host: &mut GameScriptHost, classes: &[i32], radius: f32, filter: Option<u64>) -> Vec<u64> {
        EngineHost::objects_of_class_in_sphere(host, classes, [0.0; 3], radius, filter)
    }

    /// `0x5D3820`: a class's list is the owners whose physics is on, the oldest "on" first. An "on" for an owner already
    /// on changes nothing, and an "off" then "on" puts the owner at the tail. The other classes' owners are not walked.
    #[test]
    fn fast_collect_walks_each_class_list_oldest_on_first() {
        let (mut host, lists) = fast_collect_host();
        for guid in [0x4000_0010, 0x4000_0011, 0x4000_0012] {
            fast_collect_on(&lists, guid, 1);
        }
        fast_collect_on(&lists, 0x4000_0013, 6);
        fast_collect_on(&lists, 0x4000_0010, 1);
        assert_eq!(fast_collect_search(&mut host, &[1], -1.0, None), vec![0x4000_0010, 0x4000_0011, 0x4000_0012]);
        lists.borrow_mut().off(&fast_collect_owner(0x4000_0011, 1));
        assert_eq!(fast_collect_search(&mut host, &[1], -1.0, None), vec![0x4000_0010, 0x4000_0012], "off leaves the others in order");
        fast_collect_on(&lists, 0x4000_0011, 1);
        assert_eq!(fast_collect_search(&mut host, &[1], -1.0, None), vec![0x4000_0010, 0x4000_0012, 0x4000_0011], "on again at the tail");
        assert_eq!(fast_collect_search(&mut host, &[6], -1.0, None), vec![0x4000_0013], "Buildings is its own list");
    }

    /// A row of two classes is walked one class after the other (`0x5D3950`): GroundVehicles is [3, 2], so the tanks
    /// (class 3) come before the cars (class 2) whatever order they were turned on in; the reverse row reverses it.
    #[test]
    fn fast_collect_appends_the_second_class_after_the_first() {
        let (mut host, lists) = fast_collect_host();
        fast_collect_on(&lists, 0x4000_0020, 2);
        fast_collect_on(&lists, 0x4000_0021, 3);
        fast_collect_on(&lists, 0x4000_0022, 2);
        fast_collect_on(&lists, 0x4000_0023, 3);
        fast_collect_on(&lists, 0x4000_0024, 6);
        assert_eq!(
            fast_collect_search(&mut host, &[3, 2], -1.0, None),
            vec![0x4000_0021, 0x4000_0023, 0x4000_0020, 0x4000_0022],
            "tanks first, then cars"
        );
        assert_eq!(
            fast_collect_search(&mut host, &[2, 3], -1.0, None),
            vec![0x4000_0020, 0x4000_0022, 0x4000_0021, 0x4000_0023],
            "the reverse row"
        );
        fast_collect_on(&lists, 0x4000_0025, 4);
        fast_collect_on(&lists, 0x4000_0026, 8);
        assert_eq!(fast_collect_search(&mut host, &[8, 4], -1.0, None), vec![0x4000_0026, 0x4000_0025], "Flying: class 8, then 4");
    }

    /// `0x5D39F2`: with a radius above 0 an owner is kept when its squared distance is at most `r*r`, so the edge is in
    /// and the next float past it is out, on each axis and on a diagonal.
    #[test]
    fn fast_collect_radius_edge_is_in_and_just_past_it_is_out() {
        let (mut host, lists) = fast_collect_host();
        let just_past = f32::from_bits(10.0f32.to_bits() + 1);
        let placed: [(u32, [f32; 3], bool); 10] = [
            (0x4000_0030, [10.0, 0.0, 0.0], true),
            (0x4000_0031, [-10.0, 0.0, 0.0], true),
            (0x4000_0032, [0.0, 10.0, 0.0], true),
            (0x4000_0033, [0.0, -10.0, 0.0], true),
            (0x4000_0034, [0.0, 0.0, 10.0], true),
            (0x4000_0035, [6.0, 0.0, 8.0], true),
            (0x4000_0036, [just_past, 0.0, 0.0], false),
            (0x4000_0037, [0.0, just_past, 0.0], false),
            (0x4000_0038, [0.0, 0.0, -just_past], false),
            (0x4000_0039, [0.0, 0.0, -10.0], true),
        ];
        for (guid, pos, _) in placed {
            fast_collect_place(&host, guid, pos);
            fast_collect_on(&lists, guid, 1);
        }
        let want: Vec<u64> = placed.iter().filter(|p| p.2).map(|p| u64::from(p.0)).collect();
        assert_eq!(fast_collect_search(&mut host, &[1], 10.0, None), want, "in: the edge on each axis and the diagonal 6,0,8");
        assert_eq!(fast_collect_search(&mut host, &[1], 9.999, None), Vec::<u64>::new(), "a smaller radius takes the edge out");
    }

    /// `0x5D3950` reads distance only for a radius above 0: 0 and -1 keep every owner, the far one and the one with no
    /// transform too (`0x5D39F2` is not reached); above 0 an owner with no transform is left out.
    #[test]
    fn fast_collect_radius_zero_and_minus_one_test_no_distance() {
        let (mut host, lists) = fast_collect_host();
        fast_collect_on(&lists, 0x4000_0040, 1);
        fast_collect_place(&host, 0x4000_0040, [1.0e6, 0.0, 0.0]);
        fast_collect_on(&lists, 0x4000_0041, 1);
        fast_collect_on(&lists, 0x4000_0042, 1);
        fast_collect_place(&host, 0x4000_0042, [3.0, 4.0, 0.0]);
        let all = vec![0x4000_0040, 0x4000_0041, 0x4000_0042];
        assert_eq!(fast_collect_search(&mut host, &[1], 0.0, None), all, "radius 0 tests no distance");
        assert_eq!(fast_collect_search(&mut host, &[1], -1.0, None), all, "radius -1 tests no distance");
        assert_eq!(fast_collect_search(&mut host, &[1], 5.0, None), vec![0x4000_0042], "5 reaches (3,4,0) on the edge; the far one and the unplaced one are out");
    }

    /// A label expression is false for an object with no label at all, also under a `!` (`0x5F8E50`); an object with
    /// labels is tested by the expression.
    #[test]
    fn fast_collect_label_filter_rejects_an_unlabelled_object_even_when_negated() {
        let (mut host, lists) = fast_collect_host();
        for guid in [0x4000_0050, 0x4000_0051, 0x4000_0052] {
            fast_collect_on(&lists, guid, 1);
        }
        EngineHost::object_add_label(&mut host, 0x4000_0050, "Vehicle");
        EngineHost::object_add_label(&mut host, 0x4000_0051, "Tank");
        EngineHost::object_add_label(&mut host, 0x4000_0051, "Vehicle");
        let f = EngineHost::object_filter_create(&mut host);
        let rows: [(&str, Vec<u64>); 4] = [
            ("Vehicle", vec![0x4000_0050, 0x4000_0051]),
            ("!Tank", vec![0x4000_0050]),
            ("!Vehicle", vec![]),
            ("Tank||Human", vec![0x4000_0051]),
        ];
        for (expr, want) in rows {
            EngineHost::object_filter_set_expr(&mut host, f, expr);
            assert_eq!(fast_collect_search(&mut host, &[1], -1.0, Some(f)), want, "{expr}");
        }
    }

    /// A guid in a filter's object set answers the set, not the label: an unlabelled member passes, and an excluded
    /// member is out even when the expression would take it.
    #[test]
    fn fast_collect_filter_set_holds_an_unlabelled_member_and_drops_an_excluded_one() {
        let (mut host, lists) = fast_collect_host();
        for guid in [0x4000_0060, 0x4000_0061, 0x4000_0062] {
            fast_collect_on(&lists, guid, 1);
        }
        EngineHost::object_add_label(&mut host, 0x4000_0061, "Tank");
        EngineHost::object_add_label(&mut host, 0x4000_0062, "Vehicle");
        let f = EngineHost::object_filter_create(&mut host);
        EngineHost::object_filter_set_expr(&mut host, f, "Tank");
        assert_eq!(fast_collect_search(&mut host, &[1], -1.0, Some(f)), vec![0x4000_0061], "the expression alone");
        EngineHost::object_filter_add(&mut host, f, 0x4000_0060, false);
        assert_eq!(fast_collect_search(&mut host, &[1], -1.0, Some(f)), vec![0x4000_0060, 0x4000_0061], "an unlabelled member of the set passes");
        EngineHost::object_filter_add(&mut host, f, 0x4000_0061, true);
        assert_eq!(fast_collect_search(&mut host, &[1], -1.0, Some(f)), vec![0x4000_0060], "an excluded member is out though labelled Tank");
    }

    /// With no class lists attached the host answers nothing, whatever the radius and the filter; so does an attached
    /// set of lists with no owner on.
    #[test]
    fn fast_collect_without_attached_lists_answers_nothing() {
        let mut host = GameScriptHost::new("vz");
        fast_collect_place(&host, 0x4000_0070, [0.0; 3]);
        let f = EngineHost::object_filter_create(&mut host);
        EngineHost::object_filter_add(&mut host, f, 0x4000_0070, false);
        for (radius, filter) in [(-1.0, None), (0.0, None), (50.0, None), (-1.0, Some(f))] {
            assert_eq!(fast_collect_search(&mut host, &[1, 2, 3], radius, filter), Vec::<u64>::new(), "radius {radius}");
        }
        let (mut empty, _lists) = fast_collect_host();
        assert_eq!(fast_collect_search(&mut empty, &[1], -1.0, None), Vec::<u64>::new(), "attached lists with no owner on");
    }
}

#[cfg(test)]
mod seat_tests {
    use super::*;

    /// Mint a handle from a literal, for tests that need a **known** guid on both sides — e.g.
    /// asserting `host.faction.accumulator(777)` after driving Lua that names 777.
    ///
    /// Scripts never do this. The engine hands handles out (`Pg.GetGuidByName`,
    /// `Player.GetLocalCharacter`) and they cross as lightuserdata; `mercs2_script::Guid` refuses to
    /// read one out of a number, because this VM's `lua_Number` is f32 and cannot carry a handle
    /// above 2^24 without aliasing a different object. Every literal below is small enough to be exact
    /// in f32, so minting one here is a faithful stand-in for an engine-supplied handle.
    fn install_guid_helper(sh: &ScriptHost) {
        let f = sh
            .lua()
            .create_function(|_, n: f64| {
                // The literal arrives through a Lua number, i.e. f32. Above 2^24 that silently
                // rounds — `__guid(0x1000_0001)` would mint 0x1000_0000 and quietly fail to match
                // the handle the host fires with. Refuse instead: a test needing a real-range guid
                // must use `set_guid`, which never crosses a number.
                assert!(
                    n.abs() < (1u64 << 24) as f64,
                    "__guid({n}) is beyond f32's exact integer range — use set_guid() instead"
                );
                Ok(mercs2_script::Guid(n as u64))
            })
            .unwrap();
        sh.lua().globals().set("__guid", f).unwrap();
    }

    /// Bind a handle to a Lua global directly, without it ever being a number.
    ///
    /// This is how the engine really gives a script a handle, and the only way to carry one at or
    /// above 2^24 — which every runtime key is (`mercs2_core::RUNTIME_KEY_BASE` = 2^30).
    #[allow(dead_code)]
    fn set_guid(sh: &ScriptHost, name: &str, g: u64) {
        sh.lua().globals().set(name, mercs2_script::Guid(g)).unwrap();
    }

    fn host_with_script() -> (Rc<RefCell<GameScriptHost>>, ScriptHost) {
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(host.clone()).unwrap();
        install_guid_helper(&sh);
        (host, sh)
    }

    /// The filter wildcards from the corpus: vehicle `0` = any vehicle, seat `"a"` = any seat, and a
    /// non-guid occupant (the string `"Hero"`) = any occupant. Case is ignored on seat and action.
    #[test]
    fn in_seat_filter_wildcards_match() {
        let (host, sh) = host_with_script();
        let (veh, rider) = (0x1000_0001u64, 0x1000_0002u64);
        // Real-range handles: bound as lightuserdata, the way the engine hands them to a script.
        set_guid(&sh, "uVeh", veh);
        set_guid(&sh, "uRider", rider);
        // `{uCharacter, 0, "d", "x"}` — wifpmcgarage.lua:472: this character leaving the driver seat of
        // ANY vehicle. Plus an any-seat and an any-occupant registration.
        sh.exec(
            &format!(
                "_hits = {{}}\n\
                 Event.Create(Event.ObjectInSeat, {{uRider, 0, \"d\", \"x\"}}, function() _hits[#_hits+1]=\"anyveh\" end)\n\
                 Event.Create(Event.ObjectInSeat, {{uRider, uVeh, \"a\", \"E\"}}, function() _hits[#_hits+1]=\"anyseat\" end)\n\
                 Event.Create(Event.ObjectInSeat, {{\"Hero\", uVeh, \"D\", \"e\"}}, function() _hits[#_hits+1]=\"anyocc\" end)"
            ),
            "@seatfilter",
        )
        .unwrap();

        // An ENTER into the driver seat: the any-seat and any-occupant filters match; the exit filter
        // must not (wrong action), even though its vehicle wildcard would otherwise accept.
        sh.fire_object_in_seat(rider, veh, "d", "e").unwrap();
        let mut hits: Vec<String> = sh.eval("return _hits").unwrap();
        hits.sort();
        assert_eq!(hits, vec!["anyocc", "anyseat"], "action must still discriminate");

        // Now the exit, from a DIFFERENT vehicle: the `0` vehicle wildcard accepts it.
        sh.exec("_hits = {}", "@r").unwrap();
        sh.fire_object_in_seat(rider, 0x9999, "d", "x").unwrap();
        assert_eq!(sh.eval::<Vec<String>>("return _hits").unwrap(), vec!["anyveh"]);
        let _ = host;
    }

    /// Vehicle labels: the tutorials register `{uChar, "helicopter", "D", "E"}` and `{uChar, "Boat", "D", "E"}`
    /// (`wiftutorialhelicopter.lua`, `wiftutorialboat.lua`). A string vehicle is a label expression, so the
    /// helicopter filter must not fire for a boat, and the boat filter must fire for the boat.
    #[test]
    fn a_vehicle_label_filter_fires_for_its_own_label_only() {
        let (host, sh) = host_with_script();
        let (boat, heli, rider) = (0x1000_0001u64, 0x1000_0002u64, 0x1000_0003u64);
        host.borrow_mut().object_add_label(boat, "boat");
        host.borrow_mut().object_add_label(heli, "helicopter");
        set_guid(&sh, "uRider", rider);
        sh.exec(
            "_hits = {}\n\
             Event.Create(Event.ObjectInSeat, {uRider, \"helicopter\", \"D\", \"E\"}, function() _hits[#_hits+1]=\"heli\" end)\n\
             Event.Create(Event.ObjectInSeat, {uRider, \"Boat\", \"D\", \"E\"}, function() _hits[#_hits+1]=\"boat\" end)",
            "@labelfilter",
        )
        .unwrap();

        // The boat tutorial's filter fires for the boat; the helicopter filter does not (the negative control).
        sh.fire_object_in_seat(rider, boat, "d", "e").unwrap();
        assert_eq!(sh.eval::<Vec<String>>("return _hits").unwrap(), vec!["boat"], "a boat must fire only the boat filter");

        // A helicopter fires the helicopter filter, and the boat filter is spent (one-shot).
        sh.exec("_hits = {}", "@r").unwrap();
        sh.fire_object_in_seat(rider, heli, "d", "e").unwrap();
        assert_eq!(sh.eval::<Vec<String>>("return _hits").unwrap(), vec!["heli"], "a helicopter must fire only the helicopter filter");
    }

    /// `"Tank && !APC"` (`wiftutorialtank.lua`) follows the `ObjectFilter` grammar: a tank fires, an APC (a tank
    /// that is also an APC) does not, and a vehicle with no labels does not (the negative control).
    #[test]
    fn a_class_expression_vehicle_filter_follows_the_label_rule() {
        let (host, sh) = host_with_script();
        let (tank, apc, bare, rider) = (0x1000_0011u64, 0x1000_0012u64, 0x1000_0013u64, 0x1000_0014u64);
        host.borrow_mut().object_add_label(tank, "tank");
        host.borrow_mut().object_add_label(apc, "tank");
        host.borrow_mut().object_add_label(apc, "apc");
        host.borrow_mut().object_add_label(bare, "helicopter");
        set_guid(&sh, "uRider", rider);
        sh.exec(
            "_hits = {}\n\
             Event.CreatePersistent(Event.ObjectInSeat, {uRider, \"Tank && !APC\", \"D\", \"E\"}, function(_, v) _hits[#_hits+1]=\"hit\" end)",
            "@classfilter",
        )
        .unwrap();
        sh.fire_object_in_seat(rider, tank, "d", "e").unwrap();
        assert_eq!(sh.eval::<Vec<String>>("return _hits").unwrap(), vec!["hit"], "a tank fires");
        sh.exec("_hits = {}", "@r1").unwrap();
        sh.fire_object_in_seat(rider, apc, "d", "e").unwrap();
        sh.fire_object_in_seat(rider, bare, "d", "e").unwrap();
        assert!(sh.eval::<Vec<String>>("return _hits").unwrap().is_empty(), "an APC and an unlabelled vehicle do not fire");
    }

    /// A vehicle string the `ObjectFilter` grammar rejects is a Lua error at `Event.Create`, not a filter that
    /// silently matches nothing.
    #[test]
    fn a_malformed_vehicle_label_expression_is_an_error_at_create() {
        let (_host, sh) = host_with_script();
        let rider = 0x1000_0021u64;
        set_guid(&sh, "uRider", rider);
        let err = sh.exec("Event.Create(Event.ObjectInSeat, {uRider, \"Tank &&\", \"D\", \"E\"}, function() end)", "@bad");
        assert!(err.is_err(), "a dangling && must not register a filter");
    }

    /// The callback receives its registered `cbargs` FOLLOWED BY `(occupant, vehicle)`.
    ///
    /// Pinned against the shipped signature that proves the order:
    /// `_OnVehicleExit(vRegion, nSlot, uCharacter, uVehicle)` registered with `{vRegion, nSlot}`
    /// (`wifpmcgarage.lua:470-523`). Getting this backwards would hand every seat handler its arguments
    /// transposed, which Lua would not complain about.
    #[test]
    fn the_callback_gets_cbargs_then_occupant_then_vehicle() {
        let (_host, sh) = host_with_script();
        let (veh, rider) = (0x1000_0001u64, 0x1000_0002u64);
        // Real-range handles: bound as lightuserdata, the way the engine hands them to a script.
        set_guid(&sh, "uVeh", veh);
        set_guid(&sh, "uRider", rider);
        sh.exec(
            &format!(
                "Event.Create(Event.ObjectInSeat, {{uRider, uVeh, \"d\", \"e\"}},\n\
                 function(a, b, uChar, uVeh)\n\
                   _got = {{a, b, tostring(type(uChar)), tostring(type(uVeh))}}\n\
                 end, {{\"region\", 7}})"
            ),
            "@seatargs",
        )
        .unwrap();
        sh.fire_object_in_seat(rider, veh, "d", "e").unwrap();
        let got: Vec<String> = sh.eval("return {tostring(_got[1]), tostring(_got[2]), _got[3], _got[4]}").unwrap();
        assert_eq!(
            got,
            vec!["region", "7", "userdata", "userdata"],
            "cbargs first, then the two handles — and handles reach scripts as userdata"
        );
    }
}

/// The lane `w1_02_engine` functions this file names in comments, checked against the exe's own bytes: each test reads the
/// vectors file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`, the exe's
/// machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item, and compares the
/// captured outputs bit for bit. Regenerate a file with
/// `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// `Pg.ResetSingletonDone` (`0x005D4BE0`). The exe writes `[0x01175A7D]` and `[0x01175A7E]` to 1 and returns 1; the port
    /// holds the first flag only (the second byte, read at `0x004BC7AF`, has no port field) and has no Lua result. Covers the
    /// first byte alone: `fn_005d4be0_part_first_flag_byte`.
    #[test]
    fn fn_005d4be0_part_first_flag_byte() {
        let v = load(include_str!("../tests/fn_vectors/005d4be0.vec"), "0x005d4be0");
        assert_eq!(v.cases.len(), 1, "one case");
        let c = &v.cases[0];
        assert_eq!(c.end, End::Returned, "the exe returns");
        let mut host = GameScriptHost::new("");
        host.reset_singleton_done();
        assert_eq!(c.outputs[1].as_slice(), &[u8::from(host.reset_singleton_done)][..], "[0x01175A7D] after the exe's write");
    }

    /// The pda state's exit, `0x4BD7F0` (the `STATE_PDA` arm of `state_exit`). The exe clears the paused byte `[0x01175A8D]`
    /// and sets the flag at `+8` of the state object; the port holds both (`paused`, `pda_state_left`). The exe also zeroes
    /// `[0x01175A78]`, which the port does not hold as a word. Covers the two flags alone: `fn_004bd7f0_part_pause_and_pda_flags`.
    #[test]
    fn fn_004bd7f0_part_pause_and_pda_flags() {
        let v = load(include_str!("../tests/fn_vectors/004bd7f0.vec"), "0x004bd7f0");
        assert_eq!(v.cases.len(), 2, "two cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "the exe returns");
            let mut host = GameScriptHost::new("");
            host.paused = true;
            host.pda_state_left = false;
            let host = Rc::new(RefCell::new(host));
            state_exit(&host, "pda");
            let h = host.borrow();
            assert_eq!(c.outputs[0][8], u8::from(h.pda_state_left), "the pda state object's +8 after the exe's write");
            assert_eq!(c.outputs[2].as_slice(), &[u8::from(h.paused)][..], "[0x01175A8D] after the exe's write");
        }
    }

    /// The pda state's enter, `0x4BD7D0` (the `STATE_PDA` arm of `state_enter`). The exe clears the flag at `+8` of the state
    /// object and sets the paused byte `[0x01175A8D]`; the port holds both. The exe also zeroes `[0x01175A78]` and sets the
    /// pads' byte `[[0x01175F7C]+0x32]`, which the port does not hold (the pads' write is logged `[unported]`). Covers the
    /// two flags alone: `fn_004bd7d0_part_pda_flag_and_paused`.
    #[test]
    fn fn_004bd7d0_part_pda_flag_and_paused() {
        let v = load(include_str!("../tests/fn_vectors/004bd7d0.vec"), "0x004bd7d0");
        assert_eq!(v.cases.len(), 2, "two cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "the exe returns");
            let mut host = GameScriptHost::new("");
            host.paused = false;
            host.pda_state_left = true;
            let host = Rc::new(RefCell::new(host));
            state_enter(&host, "pda");
            let h = host.borrow();
            assert_eq!(c.outputs[0][8], u8::from(h.pda_state_left), "the pda state object's +8 after the exe's write");
            assert_eq!(c.outputs[2].as_slice(), &[u8::from(h.paused)][..], "[0x01175A8D] after the exe's write");
        }
    }

    /// `Sys.IsLoadingOrStreaming` (`0x005E4D40`). The exe compares the current play state's name hash with `loading`
    /// (`0x96FB0F27`) and `waitforstreaming` (`0x7E289119`) and pushes the boolean on the Lua stack: the record's value word
    /// is 1 for those two and 0 otherwise, its tag word is 1, and the function returns 1. The port's
    /// `sys_is_loading_or_streaming` holds the decision; the reserve and the push are not in the port. Covers the decision
    /// alone: `fn_005e4d40_part_loading_decision`.
    #[test]
    fn fn_005e4d40_part_loading_decision() {
        let v = load(include_str!("../tests/fn_vectors/005e4d40.vec"), "0x005e4d40");
        assert_eq!(v.cases.len(), 3, "three cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "the exe returns");
            assert_eq!(u32::from_le_bytes(c.outputs[0][..4].try_into().expect("eax is a word")), 1, "the exe returns 1 after the push");
            // The state object is input 2 (L, cur, state, frame_obj, stack_buf); its name hash is the word at +4.
            let hash = u32::from_le_bytes(c.inputs[2][4..8].try_into().expect("the state's hash word"));
            let name = match hash {
                0x96FB_0F27 => "loading",
                0x7E28_9119 => "waitforstreaming",
                _ => "no_such_state",
            };
            if name != "no_such_state" {
                assert_eq!(pandemic_hash_m2(name), hash, "the name maps to the hash the exe tests");
            }
            let mut host = GameScriptHost::new("");
            host.play_state = Some((name.to_string(), 0, 0.0));
            assert_eq!(u32::from_le_bytes(c.outputs[1][4..8].try_into().expect("the record's tag word")), 1, "the record's tag is a boolean");
            let exe_bool = u32::from_le_bytes(c.outputs[1][..4].try_into().expect("the record's value word"));
            assert_eq!(u32::from(host.sys_is_loading_or_streaming()), exe_bool, "the exe's boolean for this state");
        }
    }

    /// The lobby's exit `0x4BD100` (the `STATE_LOBBY` arm of `state_exit`). The exe clears the profile manager's widget word
    /// `[[0x1176054]+0xA884]` and sets its flag `[+0xA865]` when the word is zero or the flag is set, else it writes nothing
    /// there. The port holds that pair as `profile_widget` and `profile_widget_found`. The exe also zeroes `[0x01175A78]` and
    /// `[0x00ED1D0C]` and writes four records at `[0x00ED1D08]`, which the port does not hold: the lobby exit does not log
    /// them. Covers the profile manager's pair alone: `fn_004bd100_part_profile_manager_flags`.
    #[test]
    fn fn_004bd100_part_profile_manager_flags() {
        let v = load(include_str!("../tests/fn_vectors/004bd100.vec"), "0x004bd100");
        assert_eq!(v.cases.len(), 3, "three cases");
        assert_eq!(pandemic_hash_m2("lobby"), STATE_LOBBY, "the name the exit is called with hashes to the lobby state");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "the exe returns");
            // Inputs: ed1d08 (global), recs, mgr_global (global), mgr. Outputs: mem 0x01175A78, mem 0x00ED1D0C, recs, mgr.
            let word_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"));
            let (dword_in, byte_in) = (word_at(&c.inputs[3], 43140), c.inputs[3][43109]);
            let mut host = GameScriptHost::new("");
            host.profile_widget = if dword_in == 0 { None } else { Some(u64::from(dword_in)) };
            host.profile_widget_found = byte_in != 0;
            let host = Rc::new(RefCell::new(host));
            state_exit(&host, "lobby");
            let h = host.borrow();
            let dword_out = word_at(&c.outputs[3], 43140);
            assert_eq!(h.profile_widget.map_or(0, |w| w as u32), dword_out, "the profile manager's widget word after the exe's write");
            assert_eq!(u8::from(h.profile_widget_found), c.outputs[3][43109], "the profile manager's flag after the exe's write");
            // What the exe writes that the port holds no counterpart for, checked on the exe's side so that the claim "the
            // pair is all the profile manager gets" and the list of the unheld writes stand on the captured bytes:
            // [0x01175A78] = 0.0f and [0x00ED1D0C] = 0 (both poked non-zero in the spec), the four records' dword +0 =
            // 0x352 and byte +4 = 0 at stride 0x20, and no other byte of the profile manager changed.
            assert_eq!(c.outputs[0].as_slice(), &0.0f32.to_bits().to_le_bytes()[..], "the exe zeroes [0x01175A78]");
            assert_eq!(c.outputs[1].as_slice(), &[0u8][..], "the exe zeroes [0x00ED1D0C]");
            for rec in 0..4 {
                assert_eq!(word_at(&c.outputs[2], rec * 0x20), 0x352, "record {rec}: the dword at +0");
                assert_eq!(c.outputs[2][rec * 0x20 + 4], 0, "record {rec}: the byte at +4");
            }
            let untouched = |i: &usize| !(*i == 43109 || (43140..43144).contains(i));
            assert!((0..c.outputs[3].len()).filter(untouched).all(|i| c.outputs[3][i] == c.inputs[3][i]), "the exe changes no other byte of the profile manager");
        }
    }
}

/// The lane `i2_engine_02` functions: the game-state handlers `script_host.rs` holds as arms of `state_enter`, `state_exit`
/// and the update functions, each checked against the exe's own bytes through the vectors `mercs2_probe fn-vectors` wrote
/// for its spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`).
#[cfg(test)]
mod fn_vectors_i2_engine_02 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    /// The profile manager's widget word `[+0xA884]` and flag `[+0xA865]`, which the port holds as `profile_widget` and
    /// `profile_widget_found`: the host the exe's input bytes describe.
    fn host_with_profile_pair(manager: &[u8]) -> GameScriptHost {
        let mut host = GameScriptHost::new("");
        let widget = word_at(manager, 43140);
        host.profile_widget = if widget == 0 { None } else { Some(u64::from(widget)) };
        host.profile_widget_found = manager[43109] != 0;
        host
    }

    fn assert_pair_matches(h: &GameScriptHost, manager_after: &[u8]) {
        assert_eq!(h.profile_widget.map_or(0, |w| w as u32), word_at(manager_after, 43140), "the profile manager's widget word after the exe's write");
        assert_eq!(u8::from(h.profile_widget_found), manager_after[43109], "the profile manager's flag after the exe's write");
    }

    /// The exit `0x4BDC20` of the state hashed `0xED87E746` (`lti_precache`, vtable `0xBB03F4`): the profile manager's widget
    /// word and flag, nothing else; the exe calls nothing. Every returned word of the manager is compared.
    #[test]
    fn fn_004bdc20_precache_exit() {
        let v = load(include_str!("../tests/fn_vectors/004bdc20.vec"), "0x004bdc20");
        assert_eq!(v.cases.len(), 3, "three cases");
        assert_eq!(pandemic_hash_m2("lti_precache"), 0xED87_E746, "the name the exit is called with hashes to the state's hash");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "the exe returns");
            let host = Rc::new(RefCell::new(host_with_profile_pair(&c.inputs[1])));
            state_exit(&host, "lti_precache");
            let h = host.borrow();
            assert_pair_matches(&h, &c.outputs[0]);
            assert!((0..c.outputs[0].len()).filter(|i| !(*i == 43109 || (43140..43144).contains(i))).all(|i| c.outputs[0][i] == c.inputs[1][i]), "the exe changes no other byte of the manager");
        }
    }

    /// The shell's exit `0x4B8CD0` (the `STATE_SHELL` arm of `state_exit`): `[0x01175F2F]` and `[0x01175A8D]` to 0 (the port's
    /// `shell_state` and `paused`) and the profile manager's pair. The exe also zeroes `[0x01175A78]` (no port field) and
    /// calls `0x4FB600` four times and `0x634070` once the manager's `+0xA858` is zero (both logged `[unported]`): the calls
    /// are checked on the exe's side only (their count), so the test covers the two flags and the pair:
    /// `fn_004b8cd0_part_flags_and_profile_pair`.
    #[test]
    fn fn_004b8cd0_part_flags_and_profile_pair() {
        let v = load(include_str!("../tests/fn_vectors/004b8cd0.vec"), "0x004b8cd0");
        assert_eq!(v.cases.len(), 4, "four cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "the exe returns");
            let mut host = host_with_profile_pair(&c.inputs[1]);
            host.shell_state = true;
            host.paused = true;
            let host = Rc::new(RefCell::new(host));
            state_exit(&host, "shell");
            let h = host.borrow();
            assert_eq!(u8::from(h.shell_state), c.outputs[1][0], "[0x01175F2F] after the exe's write");
            assert_eq!(u8::from(h.paused), c.outputs[2][0], "[0x01175A8D] after the exe's write");
            assert_pair_matches(&h, &c.outputs[3]);
            assert_eq!(c.outputs[0].as_slice(), &0.0f32.to_bits().to_le_bytes()[..], "the exe zeroes [0x01175A78]");
            // The exe's calls: 0x4FB600 four times, 0x634070 once when the manager's +0xA858 is zero.
            let calls = word_at(&c.outputs[4], 0);
            assert_eq!(calls, if word_at(&c.inputs[1], 43096) == 0 { 5 } else { 4 }, "the exe's call count");
        }
    }

    /// The ingame state's update `0x4BD500`: with `[0x01176120]` (the PDA widget, the port's `pda_player`) non-zero the
    /// keyboard reads the menu actions (`[[0xED4574]+0x18] = 2`, `+0x88 = 1`; the port's `menu_key_frames` = 2). The exe's
    /// call to `0x635CF0` (the profile manager's step) is not in the port. Covers the menu-action half:
    /// `fn_004bd500_part_menu_actions`.
    #[test]
    fn fn_004bd500_part_menu_actions() {
        let v = load(include_str!("../tests/fn_vectors/004bd500.vec"), "0x004bd500");
        assert_eq!(v.cases.len(), 4, "four cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "the exe returns");
            assert_eq!(word_at(&c.outputs[1], 0), 1, "the exe makes its one call, 0x635CF0");
            let pda = word_at(&c.inputs[1], 0);
            let mut host = GameScriptHost::new("");
            host.pda_player = if pda == 0 { None } else { Some(u64::from(pda)) };
            let host = Rc::new(RefCell::new(host));
            ingame_update(&host);
            let h = host.borrow();
            let (act, flag) = (word_at(&c.outputs[0], 0x18), word_at(&c.outputs[0], 0x88));
            assert_eq!((act, flag), if pda == 0 { (0, 0) } else { (2, 1) }, "the exe's writes by the widget word");
            assert_eq!(h.menu_key_frames, act, "the menu actions: +0x18 after the exe's write");
            assert!(h.pending_game_states.is_empty(), "no start press: no state is asked for");
        }
    }

    /// The pda state's update `0x4BD810`: with the exit's flag (`+8` of the state object, the port's `pda_state_left`) set,
    /// the request `ingame` (`0x57B5E35A`) goes on the state-request queue by `0x4BDD10`; always `[[0xED4574]+0x18] = 2`
    /// and `+0x88 = 1` (the port's `menu_key_frames` = 2). Compared: the queue's count and first hash, and the menu word.
    #[test]
    fn fn_004bd810_pda_update() {
        let v = load(include_str!("../tests/fn_vectors/004bd810.vec"), "0x004bd810");
        assert_eq!(v.cases.len(), 3, "three cases");
        assert_eq!(pandemic_hash_m2("ingame"), 0x57B5_E35A, "the request the exe queues is ingame");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "the exe returns");
            let mut host = GameScriptHost::new("");
            host.pda_state_left = c.inputs[0][8] != 0;
            let host = Rc::new(RefCell::new(host));
            pda_update(&host);
            let h = host.borrow();
            let queued = word_at(&c.outputs[1], 0) as usize;
            assert_eq!(h.pending_game_states.len(), queued, "the state-request queue's count");
            if queued == 1 {
                assert_eq!(pandemic_hash_m2(&h.pending_game_states[0]), word_at(&c.outputs[2], 0), "the queued request's hash");
            }
            assert_eq!(h.menu_key_frames, word_at(&c.outputs[0], 0x18), "[[0xED4574]+0x18] after the exe's write");
            assert_eq!(word_at(&c.outputs[0], 0x88), 1, "[[0xED4574]+0x88] after the exe's write");
        }
    }

    /// The profile manager's message-box reset `0x615970`: the open byte `[0x1175FBE]`, the question's words `[0x1175FC0..
    /// 0x1175FD8]` (title, text, yes, no, name hash, buttons, priority) and the command id `[0x1175FE4]` go to 0, and the two
    /// words `[0x1175FDC]`, `[0x1175FE0]` are left. That is `MessageBox::default()`, which the pause exit assigns.
    #[test]
    fn fn_00615970_message_box_reset() {
        let v = load(include_str!("../tests/fn_vectors/00615970.vec"), "0x00615970");
        assert_eq!(v.cases.len(), 1, "one case");
        let c = &v.cases[0];
        assert_eq!(c.end, End::Returned, "the exe returns");
        let mem = &c.outputs[0];
        let b = MessageBox::default();
        let at = |address: usize| &mem[address - 0x0117_5FBE..];
        assert_eq!(mem[0], u8::from(b.open), "[0x1175FBE]");
        assert_eq!(word_at(at(0x0117_5FC0), 0), b.ask.title, "[0x1175FC0] title");
        assert_eq!(word_at(at(0x0117_5FC4), 0), b.ask.text, "[0x1175FC4] text");
        assert_eq!(word_at(at(0x0117_5FC8), 0), b.ask.yes, "[0x1175FC8] yes");
        assert_eq!(word_at(at(0x0117_5FCC), 0), b.ask.no, "[0x1175FCC] no");
        assert_eq!(word_at(at(0x0117_5FD0), 0), b.name, "[0x1175FD0] name hash");
        assert_eq!(word_at(at(0x0117_5FD4), 0) as i32, b.ask.buttons, "[0x1175FD4] buttons");
        assert_eq!(word_at(at(0x0117_5FD8), 0) as i32, b.ask.priority, "[0x1175FD8] priority");
        assert_eq!(word_at(at(0x0117_5FE4), 0), b.id, "[0x1175FE4] id");
        assert_eq!(word_at(at(0x0117_5FDC), 0), 0xFFFF_FFFF, "[0x1175FDC] is not written");
        assert_eq!(word_at(at(0x0117_5FE0), 0), 0xFFFF_FFFF, "[0x1175FE0] is not written");
    }
}
