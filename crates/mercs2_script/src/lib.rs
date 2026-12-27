//! `mercs2_script` — the engine's Lua script host.
//!
//! This is the **engine** side of scripting: the VM, the module system (`import`/`inherit`/
//! `dynamic_import`), and the *mechanism* for exposing engine services to Lua (the `Sys.*` / `Debug.*`
//! / `Pg.*` / `Event.*` C-binding tables). It is asset-agnostic — it knows nothing about Mercenaries.
//! The game's Mercenaries Lua (`corpus/mercs2-luacd/src/`, the `Mrx*`/mission/contract modules) runs *on*
//! this host and drives the engine through it. This is the charter's embedded-Lua goal
//! (`docs/modernization/00_charter.md` — run migrated scripts validated by Surface B) and the
//! engine/game split in `docs/modernization/pangea_engine_alignment.md`.
//!
//! ## Seam: inversion of control
//! The host never calls the engine directly. Instead the engine implements [`EngineHost`] and hands it
//! in via [`ScriptHost::register_engine`]. The binding closures call that trait. So the dependency
//! points *into* this crate (engine → script host), never the reverse — the same shape as the original
//! `Sys.*` C-binding table calling into the native engine.
//!
//! ## What the host installs
//! - **The game's own Lua 5.1.5** (`mercs2_luac`, vendored with Pandemic's float-`lua_Number`
//!   patches) — so the shipped corpus runs as authored rather than through a compatibility layer.
//!   No migration shims: `unpack`, `table.getn`, `getfenv`/`setfenv` and friends are native here.
//!   The `PRELUDE` that remains is engine setup only — `ASSERT`, `math.randi`, the capitalized
//!   `Math` namespace.
//! - The **module system**, the engine's script loader: a script resource (INFO name, DEPS, chunk)
//!   runs when it is queued (boot, a queued parent's DEPS, `Sys.RequiredAsset`, `dynamic_import`'s
//!   dispatcher), stepped by [`mercs2_formats::script_loader::ScriptQueue`] — env (`_MODULES[name]`,
//!   `_THIS`, `[1]`, `_MODULESMETATABLE`), body, then `Init(env)` — in the exe's order
//!   ([`ScriptHost::pump_scripts`]). `import` only binds an env, `inherit` appends to the env's inherit
//!   list `[2]`; neither runs anything.
//! - The **engine binding surface**: 39 namespaces / 1094 required cfuncs, one [`bindings`] module per
//!   `luaL_Reg` table, seeded from the live Surface-B trace
//!   (`mods/lua_trace_asi/reference/binding_map.json`; human index
//!   [`docs/reverse_engineer/scripting_host_binding_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/scripting_host_binding_code_map.md) §3). Coverage is machine-readable
//!   ([`coverage_json`] → `binding_coverage.json`); the burn-down metric is `remaining` = required−real.
//! - Optionally the bring-up auto-stub layer ([`ScriptHost::enable_autostub`]): unwired Capitalized
//!   globals resolve to logged no-op stubs so the real import cascade completes, and every touched name
//!   is recorded as a reimpl-side binding trace.
//!
//! ## Module map
//! - [`ScriptHost`] — the VM + module loader + `register_engine` / `enable_autostub` / `fire_state_change`.
//! - [`EngineHost`] / [`SharedHost`] — the IoC seam the bindings call; the engine implements it.
//! - [`bindings`] — the per-namespace binding files + the coverage harness ([`install_all`], [`totals`],
//!   [`coverage_json`], [`NsCoverage`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_luac::rt::{Lua, Result as LuaResult, Table, Value};

pub mod bindings;
/// The embedded Lua VM crate, re-exported so hosts can build Lua values natively (tables, callbacks)
/// against the SAME runtime this crate links. Serializing to Lua source instead would mean splicing
/// untrusted strings (save/mission names) into a chunk. See
/// `mercs2_engine::script_host::install_boot_save_state` for the motivating consumer.
///
/// There is exactly one Lua in the workspace and this is it — the same crate the bytecode compiler
/// uses. Two Lua builds in one binary would export the same unprefixed `lua_*` symbols and run one
/// implementation's `lua_State` through the other's functions.
pub use mercs2_luac;
pub use bindings::event::{
    pad_pressed_slot, PadState, TransitionRecord,
    parse_gui_record, reticle_payload, GuiArg, GuiEvent, GuiField, GuiObservation, GuiTick, ParseFault, EQUIPPED_INITIAL, EQUIPPED_WORDS,
    RETICLE_INITIAL, RETICLE_WORDS,
};
pub use bindings::{coverage_json, install_all, totals, NsCoverage, Totals};
pub mod stubs;
pub mod docs;
pub mod attribution;
/// The Lua-boundary handle type. Engine GUIDs cross into Lua as **lightuserdata**, the way retail
/// pushes them (`FUN_0059FF50` accepts only tags 2/7; `GetAnyCharacter` writes tag 2 — see
/// [`guid`] for the full provenance), because ~114 shipped-script sites `type()`-check them.
pub mod guid;
pub use guid::Guid;
/// `Event.Boundary` containment: the exe's `FUN_005F3790` decision for a `LineRegion`, see [`boundary`].
pub mod boundary;

/// What `Pg.Spawn`'s first argument names.
#[derive(Clone, Debug, PartialEq)]
pub enum SpawnTemplate {
    /// A template name, resolved through the name index.
    Name(String),
    /// A template key passed as a handle.
    Guid(u64),
}

/// `Pg.Spawn(template, x, y, z, [yaw], [arg6], [arg7], [arg8])` as `0x5D5D20` reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct SpawnArgs {
    pub template: SpawnTemplate,
    pub pos: [f32; 3],
    /// Degrees (`[0xDF67A4]` = π/180); 0 when absent.
    pub yaw: f32,
    /// True: the new entity's RtAlphaAnimation record is removed (`0x5E0580`). Default false.
    pub remove_alpha_animation: bool,
    /// The replication request: with `Net.IsEnabled` and the template's NetCategoryInfo low nibble set,
    /// the spawn is net-registered and registers non-static. Default true.
    pub net: bool,
    /// The entity a physics collision group is copied from (INFERRED from the Xbox body); 0 for none.
    pub collision_source: u64,
}

/// `Pg.SpawnFromCamera(template, [distance], [altitude], [placement], [character], [remove alpha], [net])`
/// as `0x5D6010` reads it. Defaults, read from the exe: distance 10.0 (`0xB9C174`), altitude 1.0
/// (`0xB9B664`), placement false, character 0 (slot 0), remove alpha false, net true.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraSpawnArgs {
    pub template: SpawnTemplate,
    pub distance: f32,
    pub altitude: f32,
    /// Arg 4: the clear-overlap placement branch (`0x5D55F0`).
    pub placement: bool,
    /// Arg 5: the character whose camera slot is read (0 for none).
    pub character: u64,
    /// Arg 6: the RtAlphaAnimation removal (`0x5E0580`).
    pub remove_alpha_animation: bool,
    /// Arg 7: the replication request, as [`SpawnArgs::net`].
    pub net: bool,
}

/// `Pg.FindPointFromCamera(distance, [altitude], [radius], [handle], [angle])` as `0x5D68E0` reads it.
/// Defaults, read from the exe: distance 10.0, altitude 1.0, radius -1.0 (`0xDFDB5C`: no sweep), handle 0,
/// angle 0 (degrees).
#[derive(Clone, Debug, PartialEq)]
pub struct CameraPointArgs {
    pub distance: f32,
    pub altitude: f32,
    /// Arg 3: the sweep radius; the clear-overlap sweep runs when it is greater than 0.
    pub radius: f32,
    /// Arg 4: the viewer whose camera slot is read (0 for none).
    pub handle: u64,
    /// Arg 5: degrees, rotating the camera about Y before the point is taken.
    pub angle: f32,
}

/// The numeric arguments of `Sound.AddMusicState(name, p1, p2, p3, p4, p5[, p6])` as `0x005E1FA0`
/// reads them: `p1`, `p3`, `p4` and `p6` as floats, `p2` as an integer, `p5` as one byte.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MusicStateArgs {
    pub p1: f32,
    pub p2: i32,
    pub p3: f32,
    pub p4: f32,
    pub p5: u8,
    /// The optional 7th argument; 0.0 when the call has none (`0x005E20C1`).
    pub p6: f32,
}

/// A `VO.Cue` the engine accepted: the line's id (the script host keys its callback by it) and the id of
/// the line it pre-empted, whose callback then receives `"cancel"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoStart {
    pub id: u32,
    pub displaced: Option<u32>,
}

/// Locating the decompiled game-script corpus (see `corpus.rs`) — the behavioural spec the replay
/// suites and `examples/mission_lab.rs` run against. It is vendored inside this crate; [`corpus::root`]
/// returns `Option` (`None` only when the vendored tree is absent) and callers degrade with
/// [`corpus::skip_notice`].
pub mod corpus;

/// The arguments of `0x5BD450` after the guid and the name, an absent one already at the exe's value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumanEmoteArgs {
    pub raw: bool,
    pub full_body: bool,
    pub looping: bool,
    pub keep_blend: bool,
    pub blend: f32,
    pub driven: bool,
}

/// The engine services the script bindings call. The engine (`mercs2_engine`) implements this; the
/// script host only ever talks to the engine through it. [`AiPriority`] goes with `ai_goal`. Every method here corresponds to an original
/// engine C-binding (or a small cluster of them) that Mercenaries Lua invokes.
///
/// Methods are added as the binding surface widens; it began with the boot + PMC-interior-spawn slice.
pub trait EngineHost {
    /// `Debug.Printf` / `Debug.Print` sink (the game's Lua log stream — the `[lua]` lines).
    fn log(&mut self, source: &str, msg: &str);
    /// A Lua callback threw and the seam caught it — see [`crate::attribution`]. Defaults to
    /// routing through [`log`](Self::log) with source `"mod-crash"`, so any host that already
    /// captures Lua-level logs picks these up for free; a host that wants a dedicated sink
    /// (write to `Sys.WriteToConsole`, a persistent `[mod-crash]` log, a Modkit dashboard) can
    /// override.
    fn log_mod_crash(&mut self, msg: &str) {
        self.log("mod-crash", msg);
    }
    /// `Sys.GetLevelName` — the current master level (e.g. `"vz"`).
    fn get_level_name(&self) -> String;
    /// `Sys.StartWithResources` — the dev/cheat "start rich" flag.
    fn start_with_resources(&self) -> bool {
        false
    }
    /// `Pg.GetGuidByName` — resolve a placed-object name to its runtime GUID (0 = not found; the
    /// binding maps 0 → Lua `nil` so the game's `if not uGuid` control flow is authentic).
    fn guid_by_name(&mut self, name: &str) -> u64;
    /// The world's entity-key registry (`mercs2_core::GuidMap`): names, SceneObject rows, layer
    /// records, the runtime key counter. Shared with the engine's frame loop and streaming executor;
    /// the layer and key bindings below read and write it.
    fn guids(&self) -> Rc<RefCell<mercs2_core::GuidMap>>;
    /// The next runtime entity key (the allocator `0x6746D0`: `0x40000000` up, never reused) — for
    /// objects a binding creates, such as `Player.CreatePlayer`'s player object.
    fn mint_runtime_key(&mut self) -> u64 {
        u64::from(self.guids().borrow_mut().mint_runtime())
    }
    /// `Pg.LoadLayer` / `Pg.ReloadLayer` / `Pg.UnloadLayer` (`op` = `"Load"` / `"Reload"` /
    /// `"Unload"`): make the request. False when it is refused (the binding pushes nil and tracks
    /// nothing) — [`docs/reverse_engineer/layer_load_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/layer_load_code_map.md) §2–3.
    fn layer_request(&mut self, op: &str, layer: &str, dynamic: bool) -> bool {
        self.guids().borrow_mut().request_layer(layer_op(op), layer_hash(layer), dynamic)
    }
    /// Whether a request of `op` on `layer` has completed, with its `bSuccess`; `None` while pending.
    /// The script update polls this to fire the request's callback (`FUN_005A28F0`).
    fn layer_request_status(&self, op: &str, layer: &str) -> Option<bool> {
        self.guids().borrow().layer_request_status(layer_op(op), layer_hash(layer))
    }
    /// `Pg.UnloadingStaticLayers(b)` — static layers may be unloaded while set (`[0x1175F58]`).
    fn set_unloading_static_layers(&mut self, on: bool) {
        self.guids().borrow_mut().unloading_static_layers = on;
    }
    /// `Pg.GetUnloadingStaticLayers()`.
    fn unloading_static_layers(&self) -> bool {
        self.guids().borrow().unloading_static_layers
    }
    /// `Pg.IsStaticLayer(name)` — the layer record's static bit.
    fn is_static_layer(&self, layer: &str) -> bool {
        self.guids().borrow().layer(layer_hash(layer)).is_some_and(|r| r.statik)
    }
    /// `guid`'s activation state (SceneObject `+0x18` bits 12..13: 0 asleep, 1 waking, 2 awake);
    /// `None` without a SceneObject row. `Object.IsAwake` (`0x5CF300`) is state 2 and
    /// `Object.IsHibernated` (`0x5CF240`) state ≠ 2, nil without a row.
    fn object_activation_state(&self, guid: u64) -> Option<u8>;
    /// Whether `guid` has an `Ai` row (`0x5857E0` on `0x17BD1C8`): the flag `Event.ObjectIsReady`'s parse (`0x5F2670`)
    /// stores at `Create`, which picks the agent path over the physics-owner path of its test (`0x5F2560`).
    fn object_has_ai_row(&self, guid: u64) -> bool;
    /// Whether `guid`'s AI state record is in state 1 with an agent (`0x58F030` -> `0x6C8740`): a person is ready then.
    fn object_ai_agent_live(&self, guid: u64) -> bool;
    /// The link count of `guid`'s physics owner (`[R + 0x50]` of `0x432740`), `None` when the object has no owner
    /// (`R` null). `Event.ObjectIsReady` on an object without an `Ai` row needs an owner with at least one link.
    fn object_physics_owner_links(&self, guid: u64) -> Option<usize>;
    /// The `Event.ObjectHibernation` entity test (`0x0246F220`, [`docs/reverse_engineer/hibernation_grid.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hibernation_grid.md)
    /// §6a): false without a SceneObject row; false unless the activation state is exactly `state`;
    /// then, with a `detail`, the entity's model (own ModelName, else its template's) must be resident
    /// at that detail level — an entity with no ModelName passes. The detail gate is not modelled: no
    /// shipped script passes a detail (the one site that forwards one, `MrxUtil.SpawnActor`'s `nDetail`,
    /// passes nil), so a detail is a hard error.
    fn object_hibernation_passes(&self, guid: u64, state: u8, detail: Option<i32>) -> bool {
        if let Some(d) = detail {
            panic!("Event.ObjectHibernation on {guid:#x} with model detail {d}: the detail gate is not modelled");
        }
        self.object_activation_state(guid) == Some(state)
    }
    /// The `Event.ObjectHibernation` layer form: true at layer status 3; at status 2 or 4, when every
    /// entity the (dynamic) layer placed passes the entity test; false otherwise
    /// ([`docs/reverse_engineer/layer_load_code_map.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/layer_load_code_map.md) §4).
    fn layer_hibernation_passes(&self, layer: &str, state: u8, detail: Option<i32>) -> bool {
        let h = layer_hash(layer);
        let (status, keys) = {
            let gm = self.guids();
            let gm = gm.borrow();
            (gm.layer(h).map(|r| r.status), gm.keys_of_runtime_layer(h))
        };
        match status {
            Some(3) => true,
            Some(2 | 4) => keys.into_iter().all(|k| self.object_hibernation_passes(u64::from(k), state, detail)),
            _ => false,
        }
    }
    /// `Pg.GetAllLandingZones(nSlot)` — the transit landing pads serving **co-op player slot** `nSlot`,
    /// as `(landing-zone number, pad guid)` pairs in ascending zone order.
    ///
    /// Empty when the host has no world loaded — a world with no pads honestly has none.
    ///
    /// ⚠ Two shapes here are easy to get wrong and both are pinned by the corpus:
    /// * `nSlot` is the **player slot**, not a category. `MrxTransit.Reset` calls this with `1` and `2`
    ///   and zips the results into `{uLocation1, uLocation2}`, whose only consumer is
    ///   `MrxUtil.TeleportHeroesToLocations` — hero N lands on pad N
    ///   (`corpus/mercs2-luacd/src/resident/mrxtransit.lua:328-342,89`).
    /// * The Lua table is keyed by the **absolute zone number**, which is *sparse* — retail vz ships
    ///   1..8, 12, 15..18, 20..25, 27..30 — not by dense position. `Reset` writes
    ///   `_tLandingZones[nIndex]` straight from the iteration key, and missions address zones by
    ///   absolute number (`MrxTransit.SetLocationIsNuked(30, …)`, `vz/wifmissionflow.lua:1245`).
    fn landing_zones(&self, slot: u32) -> Vec<(u32, u64)> {
        let _ = slot;
        Vec::new()
    }
    /// `Pg.Spawn` (`0x5D5D20`, Xbox `0x82336B70`) — instantiate a worldentity template as a runtime
    /// entity: its key, SceneObject row and grid registration, then a direct activation when a viewer
    /// is in range ([`docs/reverse_engineer/hibernation_grid.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hibernation_grid.md) §6 "Runtime spawns"). Returns the new
    /// key, 0 (Lua `nil`) when retail returns nil; an error is raised into Lua.
    fn pg_spawn(&mut self, spawn: &SpawnArgs) -> Result<u64, String>;
    /// `Pg.SpawnFromCamera` (`0x5D6010`): the cargo spawn at the camera's forward point, ground-clamped, `+ altitude`.
    /// Returns the new key, 0 (nil) when retail returns nil. No default body: a host that does not model the camera
    /// names it.
    fn pg_spawn_from_camera(&mut self, spawn: &CameraSpawnArgs) -> Result<u64, String>;
    /// `Pg.FindPointFromCamera` (`0x5D68E0`): the point the camera's forward `distance` reaches, `None` when the
    /// host has no camera pose or no ground to read (the caller returns nil, never an origin). No default body.
    fn pg_find_point_from_camera(&mut self, point: &CameraPointArgs) -> Result<Option<[f32; 3]>, String>;
    /// `Object.SetName` — bind a placed name to a runtime GUID.
    fn object_set_name(&mut self, guid: u64, name: &str);
    /// `Object.SetPosition` — move an actor to a world position.
    fn object_set_position(&mut self, guid: u64, pos: [f32; 3]);
    /// `Object.SetYaw` — set an actor's heading (degrees).
    fn object_set_yaw(&mut self, guid: u64, yaw: f32);
    /// `Object.SetTransformToObject` (`0x005CD1F0`): `object` takes `target`'s hardpoint `hardpoint` (the answer of
    /// `0x006886A0`: its row 3 the position, `FUN_008231D0` of it the rotation), or else `target`'s own transform
    /// (`0x00665AF0`), in one SetTransform (`0x006658B0`). `hardpoint` 0 = none. Answers whether the call returns
    /// true: false is the nil of a target with no transform, and of a hardpoint lookup this host cannot make.
    /// No default body beyond the log line: a host with a world overrides it.
    fn object_set_transform_to_object(&mut self, object: u64, target: u64, hardpoint: u32) -> bool {
        println!("[unported] 0x005CD1F0 Object.SetTransformToObject(0x{object:08X}, 0x{target:08X}, hardpoint 0x{hardpoint:08X}): this host has no world");
        false
    }
    /// Whether `guid` has a place to read (`FUN_00665AF0` finds a row): `Object.GetPosition` answers nil when not
    /// (a removed object), PROVEN in the original (scenes/script/object_remove.scene).
    fn object_has_place(&self, guid: u64) -> bool {
        let _ = guid;
        true
    }
    /// `Object.GetPosition`.
    fn object_get_position(&mut self, guid: u64) -> [f32; 3] {
        let _ = guid;
        [0.0; 3]
    }
    /// The name of the state of `guid`'s winch owner (`Object.GetWinchState`, `0x5D2250`); `None` when it has none.
    fn winch_state(&self, guid: u64) -> Option<&'static str> {
        let _ = guid;
        None
    }
    /// `Object.SetWinchState` (`0x5D2350`).
    fn winch_set_state(&mut self, guid: u64, name: &str) {
        let _ = (guid, name);
    }
    /// The cargo `guid`'s winch owner holds (`Object.IsWinching`, `0x5D1DE0`).
    fn winch_cargo(&self, guid: u64) -> Option<u64> {
        let _ = guid;
        None
    }
    /// The winch owner holding the cargo `guid` (`Object.IsWinched`, `0x5D1EA0`).
    fn winched_by(&self, guid: u64) -> Option<u64> {
        let _ = guid;
        None
    }
    /// `Object.AttachCargoToWinch(cargo, owner)` (`0x5D1FE0`).
    fn winch_attach(&mut self, cargo: u64, owner: u64) {
        let _ = (cargo, owner);
    }
    /// `Object.DetachCargoFromWinch(owner)` (`0x5D21C0`).
    fn winch_detach(&mut self, owner: u64) {
        let _ = owner;
    }
    /// `Pg.GetObjectsInArea` (`0x005D4910`): the keys of the objects in the box of half-side `radius` around
    /// `centre`. `filter` is the fifth argument when the call passed a string: a label expression. A host with no world
    /// has none.
    fn objects_in_area(&mut self, centre: [f32; 3], radius: f32, filter: Option<&str>) -> Vec<u64> {
        let _ = (centre, radius, filter);
        Vec::new()
    }
    /// `Pg.FastCollect*` (`0x005D3950`, once for each of `classes` in order, into one table): the owners of the class
    /// whose physics is on, the oldest "on" first, whose position (`FUN_00665AF0`) is within `radius` of `centre` (a
    /// radius not above 0 tests no distance) and that pass the ObjectFilter `filter` (`FUN_005F8390`; `None` passes
    /// all). A host with no world has none.
    fn objects_of_class_in_sphere(&mut self, classes: &[i32], centre: [f32; 3], radius: f32, filter: Option<u64>) -> Vec<u64> {
        let _ = (classes, centre, radius, filter);
        Vec::new()
    }
    /// `Object.GetYaw` (`0x005CC4E0`): the heading in degrees, `None` when GetTransform (`FUN_00665AF0`) finds no
    /// row for `guid`, which the binding pushes as nil (`0x005CC563` → `0x005CC5B0`).
    fn object_get_yaw(&mut self, guid: u64) -> Option<f32> {
        let _ = guid;
        None
    }
    /// `FUN_00665AF0` (GetTransform) for `Event.Boundary` (`crate::boundary`): the guid's position, `None` when it has
    /// no row, which the exe's containment reads as no answer. A host with no world has no rows.
    fn boundary_transform(&self, guid: u64) -> Option<[f32; 3]> {
        let _ = guid;
        None
    }
    /// What a Minimap objective with a guid reads (`0x00620620`): GetTransform (`FUN_00665AF0`)'s position and the
    /// heading of its rotation (`0x00823BC0`, radians); `None` when it has no row.
    fn minimap_objective_place(&self, guid: u64) -> Option<([f32; 3], f32)> {
        println!("[unported] 0x00620620 Minimap objective of guid {guid:#x}: this host has no world for GetTransform 0x00665AF0, so the node is placed at its own point");
        None
    }
    /// The placed `LineRegion` shape of the region entity (the class lookup `0x45F050` for tag `0x6310807F`): `None`
    /// when the entity has no record or its asset is not placed, which the exe's lookup also reads as no record. A
    /// host with no world has no regions.
    fn boundary_region_shape(&self, region: u64) -> Option<mercs2_formats::lineregion::LineShape> {
        let _ = region;
        None
    }
    /// The sphere pool row of the region's key (`0x005857E0` on the pool `0x17BDA38`, the row's first word as an f32
    /// radius; `0x5CF6C0` reads it). `None` when no row, which the exe's lookup also reads as none. A host with no
    /// world has no rows.
    fn boundary_sphere_radius(&self, region: u64) -> Option<f32> {
        let _ = region;
        None
    }
    /// The circle pool row of the region's key (`0x005857E0` on the pool `0x17BDC18`, the first word as an f32 radius;
    /// `0x5CF6C0` reads it when the key has no sphere row). `None` when no row. A host with no world has no rows.
    fn boundary_circle_radius(&self, region: u64) -> Option<f32> {
        let _ = region;
        None
    }
    /// The line-region pool row of the region's key (`0x005857E0` on the pool `0x17BDC68`; its one word is the
    /// `lineregion` asset's name hash, `0x5CF6C0` at `0x005CF746`). `None` when no row. A host with no world has no rows.
    fn boundary_line_row(&self, region: u64) -> Option<u32> {
        let _ = region;
        None
    }
    /// The class lookup `0x0045F050` (tag `0x6310807F`) of a line-region word: the loaded `lineregion` asset placed, its
    /// shape. `None` when the asset is not loaded (the exe's lookup finds no record). A host with no world has none.
    fn boundary_line_asset(&self, word: u32) -> Option<mercs2_formats::lineregion::LineShape> {
        let _ = word;
        None
    }
    /// The region lookups of `AddBoundary`'s body `0x2D20000`: the region's `LineRegion` asset placed (`0x45F000`,
    /// `0x45E970`) and its `BoundaryData` word; `None` when it has no record or asset, which the body answers false.
    fn boundary_region_add(&mut self, region: u64) -> Option<(mercs2_formats::lineregion::LineShape, Option<u32>)> {
        println!("[unported] 0x02D20000 AddBoundary of region {region:#x}: this host has no world for the LineRegion record 0x17BDC68 and BoundaryData 0x17BDCB8");
        None
    }
    /// Whether net client slot `slot` (`0..`[`NET_CLIENT_SLOTS`]) is in use: the word at `+0x10` of the 0x18-byte slot at
    /// `+0x11164 + 0x18 * slot` of the net object (`0x700AC5`). A host with no net clients has none.
    fn net_client_slot_in_use(&self, slot: u8) -> bool {
        thread_local! { static SAID: std::cell::Cell<bool> = const { std::cell::Cell::new(false) } }
        if slot == 0 && !SAID.with(|s| s.replace(true)) {
            println!("[unported] 0x00700AB0 net client slots (net object +0x11164): this host has no net clients, so no slot is sent to");
        }
        false
    }
    /// The virtual method at `+0x14` of net client slot `slot` (`0x700ACB`), called with the 8-byte message block
    /// `message`. Never reached on a host whose slots are not in use.
    fn net_client_send(&mut self, slot: u8, message: [u8; 8]) {
        println!("[unported] virtual +0x14 of net client slot {slot} (called at 0x00700AF2): message {message:02x?} is not sent");
    }
    /// `MrxUtil._TeleportHero` — move the player to a world position. (Lua binding wired in a later
    /// phase, once its C-binding bottom-out is pinned; the seam is final.)
    fn teleport_hero(&mut self, pos: [f32; 3]);

    // ===== The player concern (`Player.*` — 107 cfuncs) → `mercs2_player`. =====
    //
    // Two accessors replace the 43 bespoke `player_*` methods this trait used to declare. Same shape as
    // `hud()`/`hud_ref()` above: the leaf crate owns the state and the binding bodies call it directly,
    // so widening the `Player` surface never widens this trait again.
    //
    // The Player rewrite reworked all 107 bodies against `player_code_map.md`. The old methods encoded several
    // things the map contradicts — a native 1e9 cash clamp (it is a Lua soft-clamp scoped to
    // `MrxPmc.AddCashQty`), `GetAnyCharacter` as a lookup (it pushes a constant sentinel), and
    // `player_max_players`/`player_current_players` conflating four independent retail numbers.
    /// The player roster + the profile/economy singleton, if this host owns one.
    ///
    /// The real game host does; smoke and example hosts return `None`, and the `Player.*` surface then
    /// degrades to nil/neutral — which is also what retail does for an unresolved handle
    /// (`FUN_004B2A50` is `push nil; return 1`, and shipped scripts rely on `if Player.X(u) then`).
    ///
    /// A borrow of the host's cell: the engine host shares the one roster with its streaming world (the
    /// Players relation a weapon's pending owner resolves through at a later activation).
    fn player_world(&mut self) -> Option<std::cell::RefMut<'_, mercs2_player::PlayerWorld>> {
        None
    }
    /// Read-only view, for the `Get*` / `Is*` queries.
    fn player_world_ref(&self) -> Option<std::cell::Ref<'_, mercs2_player::PlayerWorld>> {
        None
    }

    // ===== Object: health / life / labels (the highest-traffic `Object` cfuncs). =====
    /// `Object.GetHealth` (`0x005CBDB0`): the RuntimeHealth `cur`, else the `Health` record, 0 when the record or the
    /// SceneObject latch says dead, and `None` (nil) for a key with neither (the exe pushes nil, `FUN_004B2A50`).
    fn object_health(&self, guid: u64) -> Option<f32> {
        let _ = guid;
        None
    }
    /// `Object.GetNodeHealth` (`0x5CC120`): the current health (`u16` at `+6` of the node's 12-byte record, as a float) of
    /// `node` (a hash) in `guid`'s RuntimeNodeHealth row (`0x5857E0` on `0x17BEFC8`, then the node lookup `0x435140`).
    /// The exe answers 0.0 for an object without a row and for a node the row has none of; a host without rows has none.
    fn object_node_health(&self, guid: u64, node: u32) -> f32 {
        let _ = (guid, node);
        0.0
    }
    /// Whether the exe's health read `0x5F12D0` (node 0) finds a record for `guid`: the object has health. The
    /// `Event.ObjectHealth` parse rejects a guid without one ("Invalid object"), and its test is false for it. A host
    /// without objects has none, so this default answers false.
    fn object_has_health_record(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }
    /// `guid`'s RuntimeNodeHealth row (container `0x017BEFC8`) as `(node hash, current health)` in entry order (the u16 at
    /// `+6` of each 12-byte entry, `0x5F12D0`); `None` for an object with no row. A host without objects has none.
    fn object_part_healths(&self, guid: u64) -> Option<Vec<(u32, f32)>> {
        let _ = guid;
        None
    }
    /// `0x649440(guid, node)`, the lookup `0x5F1530` makes in the NodeHealth component class (`0xDF8890`) for a node
    /// other than `*`: whether `guid`'s type declares an entry for that node hash, at whatever health. A host without
    /// objects declares none.
    fn object_has_node_health(&self, guid: u64, node: u32) -> bool {
        let _ = (guid, node);
        false
    }
    /// The controller slot `slot`'s state (`[0xED1D08]+8`, its state object at `+0`) as the exe's button queries read
    /// it (`0x4BEAB0`, `0x4BEB50`, `0x4BEBF0`). `None` is a slot with no state: the exe's null pointer, skipped. A host
    /// without controllers has none.
    fn pad_state(&self, slot: u8) -> Option<PadState> {
        let _ = slot;
        None
    }
    /// The controller slot a player guid holds (`0xDF9B90`'s node `+0x30`); `None` for a guid that holds none.
    fn player_slot(&self, guid: u64) -> Option<u8> {
        let _ = guid;
        None
    }
    /// `SetPlayerPDAWidget(player, id)` (`0x5BA500`) after its player resolved: the player's PDA widget, and the
    /// game-state request it makes. A host without a game-state machine has nothing to set.
    fn set_player_pda_widget(&mut self, player: u64, widget: u64) {
        let _ = (player, widget);
    }
    /// `Player.ClearGPS` → `0x6A0FB0` after the player object's GPS target is cleared: the engine's half (the GUI's
    /// `ClearGPSDest`). A host without a GUI has nothing to tell.
    fn clear_gps(&mut self, player: u64) {
        println!("[unported] 0x006A0FB0 ClearGPS of {player:#x}: this host has no GUI to tell ClearGPSDest, no PDA movie and no Minimap route");
    }
    /// `SetMinimapOwner(id, guid)` (`0x5B93C0`) on a Minimap widget: a guid the player table holds (`0x423DC0`) takes
    /// the widget at its `+0x394` (`0x5B9493`), which its GPS fills.
    fn set_minimap_owner(&mut self, widget: u64, owner: u64) {
        println!("[unported] 0x005B93C0 SetMinimapOwner({widget}, {owner:#x}): this host has no player table, so no player's +0x394 takes the widget (0x5B9493)");
    }
    /// `SetFlashPauseMenu` (`0x5BB6C5`) / `RemoveFlashPauseMenu` (`0x5BB79D`): `[0x1175F4C]`, the Flash widget the
    /// pause menu runs in, or none.
    fn set_flash_pause_menu(&mut self, widget: Option<u64>) {
        let _ = widget;
    }
    /// `[0x1175F4C]`.
    fn flash_pause_menu(&self) -> Option<u64> {
        None
    }
    /// The frame's pressed, held and released pad bits (`InputRecord`: bit `i` is the Lua `Joystick` pad index `i`),
    /// fed by the game once per tick. A host that takes no input ignores them.
    fn set_pad_bits(&mut self, pressed: u64, held: u64, released: u64) {
        let _ = (pressed, held, released);
    }
    /// `Object.SetHealth`.
    fn object_set_health(&mut self, guid: u64, hp: f32) {
        let _ = (guid, hp);
    }
    /// `Object.GetMaxHealth` (`0x005CC030`): the RuntimeHealth `max`, else the `Health` record's `+0`, and `None` (nil,
    /// `FUN_004B2A50`) for a key with neither.
    fn object_max_health(&self, guid: u64) -> Option<f32> {
        let _ = guid;
        None
    }
    /// `Object.IsAlive`.
    fn object_is_alive(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }
    /// `Object.Kill`.
    fn object_kill(&mut self, guid: u64) {
        let _ = guid;
    }
    /// Whether the last `Object.Kill` of `guid` went to the engine's kill queue (`FUN_0042BE60`): its kill handler then
    /// posts the ObjectDeath event itself (`FUN_004D5140`), so the binding does not fire it.
    fn object_kill_queued(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }
    /// `Object.Revive` (`0x005CE170`): `fraction` of the max health the object comes back with.
    fn object_revive(&mut self, guid: u64, fraction: f32) {
        let _ = (guid, fraction);
    }
    /// `FUN_004CF150` (`0x004CF150`), called by `Vehicle.RestoreHealth` (`0x005E99A0`) and first by `Object.Revive`
    /// (`0x005CE170`): a key with a RuntimeHealth row gets `cur` = `max`; a key without one gets none made.
    fn restore_runtime_health(&mut self, guid: u64) {
        let _ = guid;
    }
    /// `Object.Remove`.
    fn object_remove(&mut self, guid: u64) {
        let _ = guid;
    }
    /// `Object.GetName`.
    fn object_name(&self, guid: u64) -> String {
        let _ = guid;
        String::new()
    }
    /// `Object.AddLabel`.
    fn object_add_label(&mut self, guid: u64, label: &str) {
        let _ = (guid, label);
    }
    /// `Object.RemoveLabel`.
    fn object_remove_label(&mut self, guid: u64, label: &str) {
        let _ = (guid, label);
    }
    /// `Object.HasLabel`.
    fn object_has_label(&self, guid: u64, label: &str) -> bool {
        let _ = (guid, label);
        false
    }

    // ===== ObjectFilter — the script-side object query (label expr + include/exclude sets). =====
    /// `ObjectFilter.Create()` → a fresh filter handle.
    fn object_filter_create(&mut self) -> u64 {
        0
    }
    /// `ObjectFilter.Copy(src)` → a duplicate filter handle.
    fn object_filter_copy(&mut self, src: u64) -> u64 {
        let _ = src;
        0
    }
    /// `ObjectFilter.SetFilter(f, expr)` — set the label boolean-expression predicate.
    fn object_filter_set_expr(&mut self, handle: u64, expr: &str) {
        let _ = (handle, expr);
    }
    /// `ObjectFilter.AddObject(f, guid, bExclude)` — add to the **exclude** set when `true`, else the
    /// include set. Note the polarity: retail's third argument is `bExclude` (proven in the Xbox
    /// build's add primitive), and it was inverted here until 2026-07-26.
    fn object_filter_add(&mut self, handle: u64, guid: u64, exclude: bool) {
        let _ = (handle, guid, exclude);
    }
    /// `ObjectFilter.RemoveObject(f, guid)`.
    fn object_filter_remove(&mut self, handle: u64, guid: u64) {
        let _ = (handle, guid);
    }
    /// `ObjectFilter.ClearObjects(f)` / `ClearFilter(f)`.
    fn object_filter_clear(&mut self, handle: u64) {
        let _ = handle;
    }
    /// `ObjectFilter.UsePlayers(f, on)`.
    fn object_filter_use_players(&mut self, handle: u64, on: bool) {
        let _ = (handle, on);
    }
    /// `ObjectFilter.GetObjects(f)` — the explicitly-included object GUIDs.
    fn object_filter_objects(&self, handle: u64) -> Vec<u64> {
        let _ = handle;
        Vec::new()
    }
    /// `ObjectFilter.GetCoopPlayerGuid(f)` — the player sentinel in the filter's set, if any.
    fn object_filter_coop_player_guid(&self, handle: u64) -> Option<u64> {
        let _ = handle;
        None
    }
    /// `ObjectFilter.Eval(f, guid)` — whether `guid` passes the filter (label predicate + sets).
    fn object_filter_eval(&self, handle: u64, guid: u64) -> bool {
        let _ = (handle, guid);
        false
    }
    /// `ObjectFilter._GC(f)` — free a filter handle.
    fn object_filter_gc(&mut self, handle: u64) {
        let _ = handle;
    }
    /// Whether `handle` is a live filter (created and not yet `_GC`ed). An `Event.ObjectDeath` argument is a filter
    /// handle only when it is live; otherwise it is read as a guid (see `bindings::event`).
    fn object_filter_live(&self, handle: u64) -> bool {
        let _ = handle;
        false
    }

    // ===== HUD widget tree + markers (`Hud.*` / `Gui._Marker*`) → `mercs2_ui`. =====
    /// The retained-mode HUD widget tree, if this host owns one (the real game host does; the smoke/
    /// test hosts return `None` and the `Hud.*` mutators become no-ops).
    fn hud(&mut self) -> Option<&mut mercs2_ui::WidgetTree> {
        None
    }
    /// Read-only view of the HUD widget tree (for `Get*` queries).
    fn hud_ref(&self) -> Option<&mercs2_ui::WidgetTree> {
        None
    }
    /// The HUD world-marker set, if this host owns one.
    fn markers(&mut self) -> Option<&mut mercs2_ui::MarkerSet> {
        None
    }
    /// Read-only view of the HUD marker set.
    fn markers_ref(&self) -> Option<&mercs2_ui::MarkerSet> {
        None
    }

    // ===== Render / post-FX parameter state (`Atmosphere`/`Bloom`/`Graphics`/`Fade`) → mercs2_core. =====
    /// The global render/post-FX parameter state, if this host owns one.
    fn render_state(&mut self) -> Option<&mut mercs2_core::RenderSettings> {
        None
    }
    /// Read-only view of the render state (for `Get*` queries).
    fn render_state_ref(&self) -> Option<&mercs2_core::RenderSettings> {
        None
    }

    // ===== Cinematic camera controller (`CameraFx.*` — script-driven camera pose/shake/blend). =====
    /// `SetYaw`/`GetYaw` (heading, radians).
    fn camera_set_yaw(&mut self, yaw: f32) {
        let _ = yaw;
    }
    fn camera_yaw(&self) -> f32 {
        0.0
    }
    /// `SetPitch`/`GetPitch` (elevation, radians).
    fn camera_set_pitch(&mut self, pitch: f32) {
        let _ = pitch;
    }
    fn camera_pitch(&self) -> f32 {
        0.0
    }
    /// `SetFOV`/`GetFOV` (field of view, degrees).
    fn camera_set_fov(&mut self, fov: f32) {
        let _ = fov;
    }
    fn camera_fov(&self) -> f32 {
        60.0
    }
    /// `SetPosition` / `SetLookAt` — the camera eye + target in world space.
    fn camera_set_position(&mut self, pos: [f32; 3]) {
        let _ = pos;
    }
    fn camera_set_lookat(&mut self, target: [f32; 3]) {
        let _ = target;
    }
    /// `Camera.Shake(camera, shake, target, amplitude, time)` (`0x5AF2D0`): posts the camera message of the
    /// named shake at `target`'s position, the target as its key. Returns whether it posted: the command returns
    /// that boolean to Lua (`0x4B86E0`), and a target without a transform record posts nothing (`0x5AF3E5`).
    fn camera_shake(&mut self, shake: &str, target: u64, amplitude: f32, time: f32) -> bool {
        let _ = (shake, target, amplitude, time);
        false
    }
    /// `Blend`/`StopBlending` — whether a camera blend is in progress.
    fn camera_set_blending(&mut self, on: bool) {
        let _ = on;
    }
    /// `Follow(guid)` — the object the cinematic camera follows (0 = none).
    fn camera_follow(&mut self, guid: u64) {
        let _ = guid;
    }
    /// `Hold(on)` — freeze the camera at its current pose.
    fn camera_hold(&mut self, on: bool) {
        let _ = on;
    }
    /// `SetShot(name)` — select a named cinematic shot.
    fn camera_set_shot(&mut self, shot: &str) {
        let _ = shot;
    }

    // ===== `Human.Inventory.*` — the per-character weapon loadout. =====
    //
    // Backed by `mercs2_combat::inventory` (the `RuntimeInventory` record). The **return shapes** here
    // are load-bearing and were wrong before: `inventory_equipment_code_map.md` §10 item 5 records that
    // retail's `SetAllWeapons`, `EquipWeapon` and `DropWeapon` all push a **boolean**, `ReloadAll` pushes
    // `true` (or nil when its second argument is absent), and `DestroyAllWeapons` pushes **nothing**.
    // Shipped scripts branch on those.
    //
    // The trait stays **scalar-only**: `mercs2_script` depends on `mercs2_luac`/`mercs2_ui`/`mercs2_core`/
    // `mercs2_player` and must never name a `mercs2_combat` type. The engine impl does the ECS work.

    /// `SetAllWeapons(uChar, …)` — destroy the current loadout, then apply at most 2 primaries + 2
    /// secondaries. Returns whether the apply succeeded (a locked human rejects it one call deeper).
    fn inventory_set_weapons(&mut self, character: u64, weapons: Vec<u64>) -> bool {
        let _ = (character, weapons);
        false
    }
    /// `GetAllWeapons(uChar [, bExcludeFlagged])` — **one** array: primaries (equipped first), then
    /// secondaries.
    ///
    /// ⚠ One table, not two. §4.4 reads the epilogue as `lua_createtable` + N × `rawseti` then
    /// `return 1`; §7.3 shows the Lua side taking it as a single value. Ordering is still load-bearing
    /// — `mrxplayer.lua:666,702` pairs the results of the **two calls** positionally.
    ///
    /// `exclude_flagged` filters the per-edge **exclude** bit `0x02`, not the equipped bit `0x01`.
    fn inventory_weapons(&self, character: u64, exclude_flagged: bool) -> Vec<u64> {
        let _ = (character, exclude_flagged);
        Vec::new()
    }
    /// `GetPrimaryWeapon(uChar)` — the equipped primary, falling back to the other primary slot.
    /// `0` = none → nil.
    fn inventory_primary(&self, character: u64) -> u64 {
        let _ = character;
        0
    }
    /// `GetSecondaryWeapon(uChar)` — the equipped secondary, falling back to the previous one.
    fn inventory_secondary(&self, character: u64) -> u64 {
        let _ = character;
        0
    }
    /// `GetVehicleWeapon(uChar)` — the mounted weapon slot. **No fallback**; retail also returns nil
    /// when it is 0, and the binding has zero shipped call sites.
    fn inventory_vehicle_weapon(&self, character: u64) -> u64 {
        let _ = character;
        0
    }
    /// `EquipWeapon(uChar, uWeapon)` — equip a carried weapon into the slot its own `Equipment` class
    /// selects. Returns a boolean.
    fn inventory_equip(&mut self, character: u64, weapon: u64) -> bool {
        let _ = (character, weapon);
        false
    }
    /// `DropWeapon(uChar, uWeapon)` — detach, promoting the fallback into the vacated slot. Returns a
    /// boolean.
    fn inventory_drop(&mut self, character: u64, weapon: u64) -> bool {
        let _ = (character, weapon);
        false
    }
    /// `DestroyAllWeapons(uChar)` — queue every carried weapon for **deferred** destruction. Pushes
    /// nothing.
    fn inventory_destroy_all(&mut self, character: u64) {
        let _ = character;
    }
    /// `ReloadAll(uChar, bSomething)` — `None` is retail's bail when argument 2 is absent, which the
    /// binding pushes as nil.
    fn inventory_reload_all(&mut self, character: u64, arg2: Option<bool>) -> Option<bool> {
        let _ = (character, arg2);
        None
    }

    // ===== Weapon ammo (`Weapon.*`) — per-weapon clip/reserve state. =====
    /// `SetClipAmmo`/`SetReserveAmmo` — set the loaded/reserve round count (clamped ≥ 0).
    fn weapon_set_ammo(&mut self, weapon: u64, clip: Option<i32>, reserve: Option<i32>) {
        let _ = (weapon, clip, reserve);
    }
    /// `GetClipAmmo`/`GetReserveAmmo` — loaded / reserve rounds.
    /// `GetClipAmmo` is nil for a thrown or trigger weapon (`0x5EA695`).
    fn weapon_clip(&self, weapon: u64) -> Option<i32> {
        let _ = weapon;
        Some(0)
    }
    fn weapon_reserve(&self, weapon: u64) -> i32 {
        let _ = weapon;
        0
    }
    /// `GetMaxClipAmmo`/`GetMaxReserveAmmo` — capacities.
    /// `None` is the exe's nil (`0x5EA6FB`, `0x5EA75D`: no weapon, a thrown or trigger weapon, no gun row).
    fn weapon_max_clip(&self, weapon: u64) -> Option<i32> {
        let _ = weapon;
        Some(0)
    }
    fn weapon_max_reserve(&self, weapon: u64) -> i32 {
        let _ = weapon;
        0
    }
    /// `Weapon.Reload(guid, arg2)` — the reload body when argument 2 is given and above 0; `None` is retail's bail.
    fn weapon_reload(&mut self, weapon: u64, arg2: Option<bool>) {
        let _ = (weapon, arg2);
    }
    /// `IsPrimary` / `IsDesignator` — weapon class flags.
    fn weapon_is_primary(&self, weapon: u64) -> bool {
        let _ = weapon;
        false
    }
    fn weapon_is_designator(&self, weapon: u64) -> bool {
        let _ = weapon;
        false
    }

    // ===== Fire (`Fire.*`) — per-object burning state. =====
    /// `Fire.Ignite(object)` — set the object alight.
    fn fire_ignite(&mut self, object: u64) {
        let _ = object;
    }
    /// `Fire.Extinguish`/`Put(object)` — put the object's fire out.
    fn fire_extinguish(&mut self, object: u64) {
        let _ = object;
    }
    /// Whether an object is currently on fire.
    fn object_is_burning(&self, object: u64) -> bool {
        let _ = object;
        false
    }
    /// `Object.SendDamage(target, amount)` — apply `amount` damage to the target's health, killing it
    /// if health reaches zero. Returns whether the target died.
    fn object_send_damage(&mut self, target: u64, amount: f32) -> bool {
        let _ = (target, amount);
        false
    }

    // ===== Pg world regions + alarms. =====
    /// `Junk.CreateRegion(name, center, radius)` — register a trigger region; returns its handle.
    fn pg_create_region(&mut self, name: &str, center: [f32; 3], radius: f32) -> u64 {
        let _ = (name, center, radius);
        0
    }
    /// `Junk.ActivateAlarm(guid, on)` — set an alarm's active state.
    fn pg_alarm_set(&mut self, guid: u64, on: bool) {
        let _ = (guid, on);
    }
    /// `Junk.ToggleAlarm(guid)` — post word 2 to the alarm queue (`0x5C0430`); returns no values.
    fn pg_alarm_toggle(&mut self, guid: u64) {
        let _ = guid;
    }
    /// Whether an alarm is currently active.
    fn pg_alarm_active(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }

    // ===== Airstrike designators + ordnance. =====
    /// `Airstrike.EquipDesignator(player)` — give the player a full designator.
    fn airstrike_equip_designator(&mut self, player: u64) {
        let _ = player;
    }
    /// `Airstrike.RemoveDesignator(player)`.
    fn airstrike_remove_designator(&mut self, player: u64) {
        let _ = player;
    }
    /// `Airstrike.RefillDesignator(player)` — restore designator charges.
    fn airstrike_refill_designator(&mut self, player: u64) {
        let _ = player;
    }
    /// `Airstrike.FindDesignatorOwner()` — the player currently holding a designator (0 = none).
    fn airstrike_designator_owner(&self) -> u64 {
        0
    }
    /// The `Airstrike.Spawn*`/`Flyby`/`ConeSpawn` family — record an ordnance/plane spawn of `kind` at
    /// `pos`. Returns whether an engine system acted on it; `false` makes the binding say its
    /// `[unported]` line.
    fn airstrike_spawn(&mut self, kind: &str, pos: [f32; 3]) -> bool {
        let _ = (kind, pos);
        false
    }
    /// `Object.SetInvincible(guid, on = true, reason)` (`0x005CE5E0`): sets or clears the `reason`'s bit of the object's
    /// invincible word (`RtDamageFlags` `+0x02`); `None` is the exe's default reason (bit 1).
    fn object_set_invincible(&mut self, guid: u64, on: bool, reason: Option<&str>) {
        let _ = (guid, on, reason);
    }

    // ===== Sys: game-state request + autosave (the world-load handshake `loadprobe` scores). =====
    /// `Sys.RequestGameState` — request a game-state transition (`"WaitForStreaming"`,
    /// `"WaitForTether"`, `"InGame"`, …); the engine drives the FSM + fires `Event.GameStateChange`.
    fn sys_request_game_state(&mut self, state: &str) {
        let _ = state;
    }
    /// `Sys.RequestAutosave`.
    fn sys_request_autosave(&mut self) {}
    /// `Sys.IsLoadingOrStreaming` (`0x005E4D40`): whether the current game state is `loading` or
    /// `waitforstreaming`.
    fn sys_is_loading_or_streaming(&self) -> bool {
        false
    }
    /// `Sys.GuidToString` (`0x5E4A40`; v1.1 `0x5E49E0`: `sprintf(buf, "0x%08X", guid)`): the shipped scripts compare
    /// the text with upper-case, eight-digit literals (`oilrig.lua`: `"0x28825D4C"`).
    fn sys_guid_to_string(&self, guid: u64) -> String {
        format!("0x{:08X}", guid as u32)
    }
    /// `Sys.WriteToConsole(msg)` — write a line to the engine console (routed to the log sink).
    fn sys_write_to_console(&mut self, msg: &str) {
        self.log("console", msg);
    }
    /// `Sys.SetTimeScale(scale)` ↔ the global sim time multiplier the fixed-tick reads.
    fn sys_set_time_scale(&mut self, scale: f32) {
        let _ = scale;
    }
    /// The current global sim time scale (`1.0` = real time).
    fn sys_time_scale(&self) -> f32 {
        1.0
    }
    /// `Sys.SetLevelName(name)` — set the active level (`GetLevelName` reads it back).
    fn sys_set_level_name(&mut self, name: &str) {
        let _ = name;
    }
    /// `Sys.SetMasterScriptName(name)` ↔ `Sys.GetMasterScriptName`.
    fn sys_set_master_script_name(&mut self, name: &str) {
        let _ = name;
    }
    /// `Sys.GetMasterScriptName` — the master boot script name (falls back to the level name if unset).
    fn sys_master_script_name(&self) -> String {
        self.get_level_name()
    }
    /// `Sys.SetTutorialsEnabled(on)` ↔ `Sys.TutorialsEnabled`.
    fn sys_set_tutorials_enabled(&mut self, on: bool) {
        let _ = on;
    }
    /// `Sys.TutorialsEnabled` — whether in-game tutorials are enabled (default true).
    fn sys_tutorials_enabled(&self) -> bool {
        true
    }
    /// `Sys.SetAutosaveEnabled(on)` — gates `Sys.RequestAutosave`.
    fn sys_set_autosave_enabled(&mut self, on: bool) {
        let _ = on;
    }
    /// `Sys.SetLuaSaveVersion(v)` — the save-format version the Lua stamps into profiles.
    fn sys_set_lua_save_version(&mut self, version: i64) {
        let _ = version;
    }
    /// `Sys.SetNumberOfViewports(n)` — split-screen viewport count.
    fn sys_set_viewports(&mut self, n: i64) {
        let _ = n;
    }
    /// `Sys.GetAssetRequestMax` (`0x5E53B0`): the size of the save manager's asset-request table (`+0xC28`).
    fn sys_asset_request_max(&self) -> i64 {
        0
    }
    /// `Sys.SetAssetRequestMax(n)` (`0x5E5310` → `0x5A22E0`): that table resized to `n`; answers whether it was.
    fn sys_set_asset_request_max(&mut self, n: i64) -> bool {
        let _ = n;
        false
    }
    /// `Sys.StartSingleplayer` — mark a single-player session started.
    fn sys_start_singleplayer(&mut self) {}

    // ===== Vehicle (the real host forwards to `mercs2_vehicle`; the harness backs it with seat state). =====
    /// `Vehicle.GetDriver` (0 = empty seat → nil).
    fn vehicle_driver(&self, veh: u64) -> u64 {
        let _ = veh;
        0
    }
    /// The vehicle a seat (a SeatLink key) is in, 0 for none: what `Player.GetControlledObject` (`0x005DAA20`) and
    /// `Object.IsPlayerControlled` (`0x005CDFF0`) read through `0x648D80`. A host with no world has no seats.
    fn vehicle_of_seat(&self, seat: u64) -> u64 {
        let _ = seat;
        0
    }
    /// `Vehicle.GetRiders(veh, kinds)` (`0x5E6C80`): the riders of the vehicle's seats whose kind character (`d` / `g` / `c`
    /// / `p`, as [`GameHost::vehicle_seat_by_type`]) is in `kinds`; a `kinds` with none of the four characters takes every
    /// seat. The binding passes the argument's default `"dgcp"` (`0x5E6C80`'s `DAT_00BBA7E4`).
    fn vehicle_riders(&self, veh: u64, kinds: &str) -> Vec<u64> {
        let _ = (veh, kinds);
        Vec::new()
    }
    /// `Vehicle.GetFromRider` — the vehicle a rider occupies (0 = on foot).
    fn vehicle_from_rider(&self, rider: u64) -> u64 {
        let _ = rider;
        0
    }
    /// `Vehicle.GetSeatFromRider`.
    fn vehicle_seat_from_rider(&self, rider: u64) -> String {
        let _ = rider;
        String::new()
    }
    /// `Vehicle.GetSeatByType`.
    fn vehicle_seat_by_type(&self, veh: u64, ty: &str) -> String {
        let _ = (veh, ty);
        String::new()
    }
    /// `Vehicle.Enter(veh, rider, seat)` → success.
    fn vehicle_enter(&mut self, veh: u64, rider: u64, seat: &str) -> bool {
        let _ = (veh, rider, seat);
        false
    }
    /// `Vehicle.Enter(veh, rider, seat, false)`: the fourth argument (`bImmediate`, default true, `0x5E813D`) false takes the
    /// animated entrance enter (`0x535CC0` -> `0x538FE0`, `0x5E81F1`) instead of the immediate seat.
    fn vehicle_enter_animated(&mut self, veh: u64, rider: u64, seat: &str) -> bool {
        self.vehicle_enter(veh, rider, seat)
    }
    /// `Vehicle.Exit(vehicle, rider, false)`: the third argument (`bImmediate`, default true) false takes the animated exit
    /// (`0x53A9F0(rider, 0, 0)`) instead of the immediate one (`0x53AD30(rider, 1)`).
    fn vehicle_exit_animated(&mut self, rider: u64) -> bool {
        self.vehicle_exit(rider)
    }
    /// `Vehicle.Exit(rider)` → success.
    fn vehicle_exit(&mut self, rider: u64) -> bool {
        let _ = rider;
        false
    }
    /// `Object.InSeat(guid)` (`0x5CD9F0`): the key of the seat this character sits in, 0 for none.
    fn object_seat(&self, guid: u64) -> u64 {
        let _ = guid;
        0
    }
    /// `Object.InVehicle(guid)` — is this character occupying a vehicle seat.
    ///
    /// Retail reads the character's own `RiderLink+0x50` (`0x005CD9F0`), so the occupancy edge belongs
    /// to the rider; implementations should key on the rider for the same reason.
    fn object_in_seat(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }
    /// `Vehicle.Usable(veh, usable)` (`0x5E96C0`): with `usable` true the vehicle's `AiUnUsable` row (container `0x17C0558`)
    /// is removed (`0x5E0580`); with false one is added when it has none.
    fn vehicle_set_usable(&mut self, veh: u64, usable: bool) {
        let _ = (veh, usable);
    }
    /// `Vehicle.IsFlying`.
    fn vehicle_is_flying(&self, veh: u64) -> bool {
        let _ = veh;
        false
    }
    /// `Vehicle.IsFlipped`.
    fn vehicle_is_flipped(&self, veh: u64) -> bool {
        let _ = veh;
        false
    }
    /// `Vehicle.SetParts(veh, part, on)`: the part by name (`LightFront`, `LightBrake`, `LightReverse`, ...).
    /// Answers whether `part` is a name the exe's switch takes (`0x5E9AA0` then answers `true`).
    fn vehicle_set_parts(&mut self, veh: u64, part: &str, on: bool) -> bool {
        let _ = (veh, part, on);
        false
    }
    /// `Vehicle.OpenDoor(veh, door)` / `Vehicle.CloseDoor(veh, door)`: `door` is the door's name.
    fn vehicle_set_door(&mut self, veh: u64, door: &str, open: bool) {
        let _ = (veh, door, open);
    }
    /// `Vehicle.SetCanPlayerUse`.
    fn vehicle_set_can_player_use(&mut self, veh: u64, can: bool) {
        let _ = (veh, can);
    }
    /// `Vehicle.EnableTurret`.
    fn vehicle_enable_turret(&mut self, veh: u64, on: bool) {
        let _ = (veh, on);
    }
    /// `Vehicle.ClearControls`.
    fn vehicle_clear_controls(&mut self, veh: u64) {
        let _ = veh;
    }
    /// The `Vehicle.Hijack*` lifecycle (`HijackStart`/`StartTankHijackMotion`/`SetHijackSuccess`/
    /// `HijackComplete`/`HijackAbort`/`HijackAbortDone`/`CancelHijack`/`SetHijackState(name)`): drive
    /// the vehicle's hijack FSM by event name and return the resulting state name.
    fn vehicle_hijack_event(&mut self, veh: u64, event: &str) -> String {
        let _ = (veh, event);
        "idle".into()
    }
    /// The current hijack state name for a vehicle (`idle` when not being hijacked).
    fn vehicle_hijack_state(&self, veh: u64) -> String {
        let _ = veh;
        "idle".into()
    }
    /// `Vehicle.SetTurretPitch`/`SetTurretYaw`/`SpinHeli` — set the turret/rotor articulation targets
    /// (radians; `spin` gates helicopter rotor). `None` leaves that field unchanged.
    fn vehicle_set_turret(&mut self, veh: u64, pitch: Option<f32>, yaw: Option<f32>, spin: Option<bool>) {
        let _ = (veh, pitch, yaw, spin);
    }

    // ===== Sound / music / VO (the real host forwards to `mercs2_audio::AudioEngine`). =====
    /// `Sound.CueSound(emitter, cue)` → cue id (0 = failed → nil). `emitter` is the object guid the
    /// cue plays on — its emitter follows the object — and 0 plays it 2D.
    fn sound_cue(&mut self, emitter: u64, cue: &str) -> u64 {
        let _ = (emitter, cue);
        0
    }
    /// `Sound.StopSound`.
    fn sound_stop(&mut self, voice: u64) {
        let _ = voice;
    }
    /// `Sound.PauseSound`.
    fn sound_pause(&mut self, voice: u64) {
        let _ = voice;
    }
    /// `Sound.SetCategoryVolume`.
    fn sound_set_category_volume(&mut self, cat: &str, vol: f32) {
        let _ = (cat, vol);
    }
    /// `Sound.SetMasterVolume`.
    fn sound_set_master_volume(&mut self, vol: f32) {
        let _ = vol;
    }
    /// `Sound.FadeCategoryDown` (`down=true`) / `FadeCategoryUp`.
    fn sound_fade_category(&mut self, cat: &str, down: bool) {
        let _ = (cat, down);
    }
    /// `Sound.StopAndFlushAllSounds`.
    fn sound_stop_all(&mut self) {}
    /// `Sound.TransitionMusic` → accepted.
    fn sound_transition_music(&mut self, state: &str) -> bool {
        let _ = state;
        false
    }
    /// `Sound.AddFactionMusic(name)` (`0x005E1800`): a table of the music system being full is an `Err`.
    fn sound_add_faction_music(&mut self, name: &str) -> Result<(), String> {
        let _ = name;
        Ok(())
    }
    /// `Sound.AddMusicState(name, p1..p5[, p6])` (`0x005E1FA0`).
    fn sound_add_music_state(&mut self, name: &str, args: MusicStateArgs) -> Result<(), String> {
        let _ = (name, args);
        Ok(())
    }
    /// `Sound.AddMusicTransition(from, to, a, b, c)` (`0x005E2110`).
    fn sound_add_music_transition(&mut self, from: &str, to: &str, a: f32, b: i32, c: i32) -> Result<(), String> {
        let _ = (from, to, a, b, c);
        Ok(())
    }
    /// `Sound.SetDynamicMusic`.
    fn sound_set_dynamic_music(&mut self, on: bool) {
        let _ = on;
    }
    /// `Sound.IsDynamicMusic`.
    fn sound_is_dynamic_music(&self) -> bool {
        false
    }
    /// `Sound.BindMusicCue(cue, state)` (`0x005E14A0`).
    fn sound_bind_music_cue(&mut self, cue: &str, state: &str) -> Result<(), String> {
        let _ = (cue, state);
        Ok(())
    }
    /// `Sound.ClearMusicCues(state)` (`0x005E1580`).
    fn sound_clear_music_cues(&mut self, state: &str) {
        let _ = state;
    }
    /// `Sound.SetFactionMusic(name)` (`0x005E1880` → `0x006001A0`).
    fn sound_set_faction_music(&mut self, name: &str) {
        let _ = name;
    }
    /// `Sound.ActivateFactionRegionMusic()` (`0x005E1CC0`).
    fn sound_activate_faction_region_music(&mut self) {}
    /// `Sound.SetRootFactionRegionMusic(name)` (`0x005E1C40`).
    fn sound_set_root_faction_region_music(&mut self, name: &str) {
        let _ = name;
    }
    /// `Sound.LockFactionMusic(lock)` (`0x005E18F0`).
    fn sound_lock_faction_music(&mut self, lock: bool) {
        let _ = lock;
    }
    /// `Sound.IsFactionLockedMusic()` (`0x005E1960`).
    fn sound_is_faction_locked_music(&self) -> bool {
        false
    }
    /// `Sound.IsActionLevelLockedMusic()` (`0x005E1B70`).
    fn sound_is_action_level_locked_music(&self) -> bool {
        false
    }
    /// `Sound.SetActionLevelsMusic(l1, l2, l3, l4)` (`0x005E19C0`).
    fn sound_set_action_levels_music(&mut self, levels: [f32; 4]) {
        let _ = levels;
    }
    /// `Sound.SetHostilityDecayRateMusic(rate)` (`0x005E1BD0`).
    fn sound_set_hostility_decay_rate_music(&mut self, rate: f32) {
        let _ = rate;
    }
    /// `Sound.SetActionThresholdsMusic(state, t0, t1)` (`0x005E1E10`).
    fn sound_set_action_thresholds_music(&mut self, state: &str, t0: f32, t1: f32) {
        let _ = (state, t0, t1);
    }
    /// `Sound.SetHijackMusic(success, resume)` (`0x005E1ED0`).
    fn sound_set_hijack_music(&mut self, success: &str, resume: &str) {
        let _ = (success, resume);
    }
    /// `Sound.SetSourceMusic(state)` (`0x005E1CF0`).
    fn sound_set_source_music(&mut self, state: &str) {
        let _ = state;
    }
    /// `Sound.AddSourceMusicEntryState(state)` (`0x005E1D60`): a 5th state is an `Err`.
    fn sound_add_source_music_entry_state(&mut self, state: &str) -> Result<(), String> {
        let _ = state;
        Ok(())
    }
    /// `Sound.ClearSourceMusicEntryStates()` (`0x005E1DF0`).
    fn sound_clear_source_music_entry_states(&mut self) {}
    /// `Sound.CueAmbience` → voice id.
    fn sound_cue_ambience(&mut self, cue: &str) -> u64 {
        let _ = cue;
        0
    }
    /// `Sound.StopAmbience`.
    fn sound_stop_ambience(&mut self) {}
    /// `Sound.GetAudioDir`.
    fn sound_audio_dir(&self) -> String {
        String::new()
    }
    /// `Sound.OpenStreamFile(path, alias)` (`FUN_005E4020`): register the stream file under its alias.
    fn sound_open_stream_file(&mut self, path: &str, alias: &str) {
        let _ = (path, alias);
    }
    /// `Sound.CloseStreamFile(name)` (`FUN_005E40D0`): close the stream file whose path or alias is
    /// `name`.
    fn sound_close_stream_file(&mut self, name: &str) {
        let _ = name;
    }
    /// `Sound._GetLibVersion` — the audio library version NUMBER (the game gates features on
    /// `>= 10/11/12`, so this must be numeric). The final PC build reports the newest tier.
    fn sound_lib_version(&self) -> i64 {
        12
    }
    /// `Sound.LockListenerPosition(lock)` — hold the audio listener where it is.
    fn sound_lock_listener(&mut self, lock: bool) {
        let _ = lock;
    }
    /// `Sound.LockActionLevelMusic(lock)` — lock/unlock the action-level dynamic music.
    fn sound_lock_action_level_music(&mut self, lock: bool) {
        let _ = lock;
    }
    /// `Sound.SetCategoryPitch(category, pitch [, length])` — set a mix category's pitch over `length`s.
    fn sound_set_category_pitch(&mut self, category: &str, pitch: f32, length: f32) {
        let _ = (category, pitch, length);
    }
    /// `Sound.LoadBank`/`LoadSoundBank`/`LoadWaveBank`/`LoadTempBank` — request a bank resident
    /// (`wave=true` ⇒ wave bank). Returns whether the load was accepted.
    fn sound_load_bank(&mut self, name: &str, wave: bool) -> bool {
        let _ = (name, wave);
        false
    }
    /// `Sound.UnloadBank`/`UnloadSoundBank`/`UnloadWaveBank`/`UnloadTempBank` — release a bank.
    fn sound_unload_bank(&mut self, name: &str, wave: bool) -> bool {
        let _ = (name, wave);
        false
    }
    /// `Sound.LoadBankWithCallback(name, sType, fCallback, tData)` / `UnloadBankWithCallback`: the same
    /// request, with a completion the binding keeps under `callback`. `wave` is `sType == "wavebank"`.
    fn sound_bank_op_with_callback(&mut self, name: &str, wave: bool, load: bool, callback: u32) -> bool {
        let _ = (name, wave, load, callback);
        false
    }
    /// The bank callbacks whose operation finished since the last call.
    fn sound_take_bank_callbacks(&mut self) -> Vec<u32> {
        Vec::new()
    }
    /// `Sound.RequestAmbienceBank(name)` — load a bank as an ambience bank.
    fn sound_request_ambience_bank(&mut self, name: &str) -> bool {
        let _ = name;
        false
    }
    /// Whether a bank is currently resident (test/introspection seam).
    fn sound_bank_loaded(&self, name: &str) -> bool {
        let _ = name;
        false
    }
    /// `VO.Cue(speaker, cue, …)`: `Some` when the engine accepts the line (see [`VoStart`]), `None` when
    /// it refuses it (`VO.Cue` returns `false`).
    fn vo_cue(&mut self, speaker: u64, cue: &str, priority: i64, subtitles: bool, net: bool) -> Option<VoStart> {
        let _ = (speaker, cue, priority, subtitles, net);
        None
    }
    /// `VO.Cancel(speaker, cue)`: cancel the active line of `speaker` whose cue is `cue` (an empty `cue`
    /// matches any line of the speaker). Returns the id of the line cancelled.
    fn vo_cancel(&mut self, speaker: u64, cue: &str) -> Option<u32> {
        let _ = (speaker, cue);
        None
    }
    /// `VO.CancelAll`: cancel the active line. Returns its id.
    fn vo_cancel_all(&mut self) -> Option<u32> {
        None
    }
    /// The active line's end, once its playback is done: its id, and `true` when it played to its end
    /// (`false` = cancelled). `None` while the line still plays.
    fn vo_take_ended(&mut self) -> Option<(u32, bool)> {
        None
    }
    /// `VO.Pause`/`Unpause`/`PauseAll`/`UnpauseAll` — pause/resume VO playback.
    fn vo_set_paused(&mut self, paused: bool) {
        let _ = paused;
    }
    /// `VO.SetCinematicMode(enable)` — cinematic VO priority mode.
    fn vo_set_cinematic_mode(&mut self, enable: bool) {
        let _ = enable;
    }

    /// `Object.GetVelocity` — speed magnitude (m/s).
    fn object_velocity(&self, guid: u64) -> f32 {
        let _ = guid;
        0.0
    }

    // ===== AI order surface (`Ai.*` → the real host forwards to `mercs2_ai::AiWorld`). =====
    // The engine supplies the mechanism (the hash-addressed action ring + the relation matrix); the
    // goal/state vocabulary is authored data (AI code map §5/§8). These post to that mechanism.
    /// `Ai.Goal` (`0x5A70B0`): the goal `goal` about `target` (0 for nothing), or a place, for the agent of `guid`.
    /// `priority` is the number or the name the script gave. `None`: refused; else the handle for [`Self::ai_remove_goal`].
    fn ai_goal(&mut self, guid: u64, goal: &str, target: u64, at: Option<[f32; 3]>, priority: AiPriority<'_>) -> Option<i64> {
        let _ = (guid, goal, target, at, priority);
        None
    }
    /// `Ai.Goal` with "PathMove" (`0x5A62E0`): the agent of `guid` goes along the `Path` entity `path`. Answers as
    /// [`Self::ai_goal`]; `None` also when that is no path.
    fn ai_path_goal(&mut self, guid: u64, path: u64, how: AiPath, priority: AiPriority<'_>) -> Option<i64> {
        let _ = (guid, path, how, priority);
        None
    }
    /// `Ai.Goal` with "Enter" (`0x5A6130`): the agent of `guid` gets into `vehicle`, into a seat that `role` will do with, the
    /// hash of "driver", "gunner" or "passenger" (0: any). Answers as [`Self::ai_goal`].
    fn ai_seat_goal(&mut self, guid: u64, vehicle: u64, role: u32, priority: AiPriority<'_>) -> Option<i64> {
        let _ = (guid, vehicle, role, priority);
        None
    }
    /// `Ai.RemoveGoal`: the goal of `handle` goes, 0 for all a script gave. Whether there was one.
    fn ai_remove_goal(&mut self, guid: u64, handle: u32) -> bool {
        let _ = (guid, handle);
        false
    }
    /// `Ai.TestDropZone` (`0x5A9D84` → `0x567740`): the request onto the AI manager's drop-zone queue with its callback
    /// pair; the serial, 0 when it is not queued. The answer goes to [`ScriptHost::fire_drop_zone`].
    fn ai_test_drop_zone(&mut self, ask: &DropZoneRequest, callback: (i32, i32)) -> u32 {
        println!("[unported] 0x00567740 the drop-zone queue (AI manager): no queue on this host; Ai.TestDropZone at {:?} with callback {callback:?} is not queued", ask.location);
        0
    }
    /// `Ai.Enable(guid, on)`: the agent of `guid` thinks or does not.
    fn ai_enable(&mut self, guid: u64, on: bool) {
        let _ = (guid, on);
    }
    /// `Ai.DirectAction(guid, actionHash)` — post a pre-hashed action to the AI ring.
    fn ai_direct_action(&mut self, guid: u64, action_hash: u32) -> bool {
        let _ = (guid, action_hash);
        false
    }
    /// `Ai.SetRelation(from, to, value)` — set the directed attitude, clamped `[-100,100]`.
    fn ai_set_relation(&mut self, from: u64, to: u64, value: i64) {
        let _ = (from, to, value);
    }
    /// `Ai.GetRelation(from, to)` — the directed attitude (`0` if unset).
    fn ai_get_relation(&self, from: u64, to: u64) -> i64 {
        let _ = (from, to);
        0
    }
    /// `Ai.SetState(guid, state, on)` — flip a named `AiBehavior` restriction flag; returns whether the
    /// state name was recognised.
    fn ai_set_state(&mut self, guid: u64, state: &str, on: bool) -> bool {
        let _ = (guid, state, on);
        false
    }
    /// The `Ai.*` **order surface** (`Role`/`Anchor`/`Squad`/`Deploy`/`SetHaste`/`RemoveGoal`/…): post
    /// the order verb, hash-addressed, to the same action ring `ai_goal` uses (AI code map §5/§8 — the
    /// order brain is data/Lua over the ring, so posting the verb *is* the engine-owned mechanism).
    fn ai_order(&mut self, guid: u64, verb: &str) -> bool {
        let _ = (guid, verb);
        false
    }
    /// `Ai.Deliver` (`0x5A8FF0`): the goal of kind 0x1A for `guid`'s agent at `at`, with the cargo's drop height and the
    /// careless flag.
    fn ai_deliver(&mut self, guid: u64, at: [f32; 3], height: f32, careless: bool) {
        let _ = (guid, at, height, careless);
    }
    /// `Ai.AddInfraction(offender, faction, amount)` — accrue a scripted infraction against `faction`
    /// (weighted by its infraction multiplier) into the faction mood accumulator.
    fn ai_add_infraction(&mut self, offender: u64, faction: u64, amount: i64) {
        let _ = (offender, faction, amount);
    }
    /// `Ai.SetInfractionMultiplier(faction, mult)` — set the standing multiplier on `faction`'s future
    /// scripted infractions (`0` disables them).
    fn ai_set_infraction_multiplier(&mut self, faction: u64, multiplier: i64) {
        let _ = (faction, multiplier);
    }
    /// `Ai.TweakAttachedSpawners(target, {SpawnerState=…, …})` — apply a spawner adjust to the attached
    /// living-world spawners in `group_mask`; returns how many spawners were affected.
    fn ai_tweak_spawners(&mut self, target: u64, group_mask: u8, state: Option<&str>, force_respawn: bool) -> u32 {
        let _ = (target, group_mask, state, force_respawn);
        0
    }
    /// `Ai.SetAttitude`/`ChangeRelation(faction, toward, value)` — write the faction manager's directed
    /// relation (drives price/pursuit/attitude events), mirrored into the AI matrix.
    fn ai_set_attitude(&mut self, faction: u64, toward: u64, relation: i64) {
        let _ = (faction, toward, relation);
    }

    // ===== Player identity / session / binding / profile: see `player_world()` above. =====
    // The 30 bespoke methods that used to sit here are gone. Two of them additionally have to be
    // *unlearned* rather than merely moved, because the map shows their defaults were wrong in kind,
    // not just in value:
    //   * `player_max_players` / `player_current_players` collapsed four independent retail numbers
    //     into two. `GetMaximumPlayers` reports a global nothing enforces, `GetMaximumLocalPlayers` and
    //     `GetCurrentLocalPlayers` are two *different* .rdata float constants (2.0 and a hardcoded
    //     1.0), and the real roster cap is three compile-time immediates. See
    //     `mercs2_player::roster`'s module docs.
    //   * `player_selected_character` returned a hero *template name* while `GetProfileCharacter`
    //     returns the profile byte at `+0x61`. They are different things; the name selection stays on
    //     the game host as `hero_character`, and the profile byte lives on
    //     `mercs2_player::PlayerProfile`.

    /// `Player.GetSelectedCharacter` — the selected hero *template* name (`chris`/`mattias`/`jen`).
    ///
    /// Retained on this trait rather than moved into `mercs2_player`, because it is the game's hero
    /// *selection*, not a field of the retail player or profile record — and note it is **not one of
    /// the 107**: it is an extra the binding installs, which `NsCoverage::real_count` filters out.
    fn player_selected_character(&self) -> String {
        String::new()
    }

    // ===== Object: the depth surface (identity / transform / physics / hibernation state). =====
    /// `Object.GetParent(guid)` (`0x005CBC50` → `0x006654B0`): the template the object was placed or
    /// spawned from, its SceneObject `0x017C02D8` row's `+0x14` (0 → nil).
    fn object_parent(&self, guid: u64) -> u64 {
        let _ = guid;
        0
    }
    /// `Object.GetModelName(guid)`.
    fn object_model_name(&self, guid: u64) -> String {
        let _ = guid;
        String::new()
    }
    /// `Object.SetModelName(guid, name)`.
    fn object_set_model_name(&mut self, guid: u64, name: &str) {
        let _ = (guid, name);
    }
    /// `Object.GetLocalizedName(guid)` (`0x005CC250`): the string table's key of the object's name, `None` for none.
    fn object_localized_name(&self, guid: u64) -> Option<u32> {
        let _ = guid;
        None
    }
    /// `Object.IsValid(guid)`.
    fn object_is_valid(&self, guid: u64) -> bool {
        guid != 0
    }
    /// `Object.IsPlayerControlled(guid)` — **returns the controlling player's GUID**, `0` for none.
    ///
    /// ⚠ Despite the `Is` prefix this is not a predicate. Retail `FUN_005CDFF0` tests the queried guid
    /// against `player+0x24` and pushes the player, and the shipped Lua consumes it as a handle:
    /// `local uPlayer = Object.IsPlayerControlled(uDriver)` (`mrxhijack.lua:504`, `:316`, `:343`;
    /// `mrxvehicle.lua:565`) feeding straight into `Player.SetInputEnabled(uPlayer, …)`. Typed as
    /// `bool`, those 74 call sites become `SetInputEnabled(true, …)`.
    fn object_is_player_controlled(&self, guid: u64) -> u64 {
        let _ = guid;
        0
    }
    /// `Object.GetInvincible(guid[, reason])` (`0x005CE4D0`): without a reason, whether the invincible word is not 0;
    /// with one, whether its bit is set.
    fn object_get_invincible(&self, guid: u64, reason: Option<&str>) -> bool {
        let _ = (guid, reason);
        false
    }
    /// `Object.GetMass(guid)`.
    fn object_mass(&self, guid: u64) -> f32 {
        let _ = guid;
        0.0
    }
    /// `Object.SetMass(guid, mass)`.
    fn object_set_mass(&mut self, guid: u64, mass: f32) {
        let _ = (guid, mass);
    }
    /// `Object.IsVisible(guid)`.
    fn object_is_visible(&self, guid: u64) -> bool {
        let _ = guid;
        true
    }
    /// `Object.SetVisible(guid, on)` (`0x5D03B0`): `on` defaults to true; answers whether the guid has an instance
    /// (`0x649C60`), false otherwise.
    fn object_set_visible(&mut self, guid: u64, on: bool) -> bool {
        let _ = (guid, on);
        false
    }
    /// `Object.GetHibernationDistance(guid)` (`0x005CF420`): the `Distance` of the HibernationControl row keyed by
    /// `guid` (`0x5857E0` on the table `0x017BD178`), else the default `DAT_00DFDB5C` = -1.0. The binding answers nil
    /// before asking, for an argument that is not a light userdata (`0x59FF50` fails on it).
    fn object_hibernation_distance(&self, guid: u64) -> f32;
    /// `Object.SetHibernationDistance(guid, dist)`.
    fn object_set_hibernation_distance(&mut self, guid: u64, dist: f32) {
        let _ = (guid, dist);
    }
    /// `Object.GetPhysicsType(guid)`.
    fn object_physics_type(&self, guid: u64) -> i64 {
        let _ = guid;
        0
    }
    /// `Object.EnablePhysics` (`on=true`) / `Object.DisablePhysics` (`0x5D0650`): whether the guid has a physics owner
    /// (`0x432740`), which the call switched; false answers nil.
    fn object_set_physics_enabled(&mut self, guid: u64, on: bool) -> bool {
        let _ = (guid, on);
        false
    }
    /// `Object.GetVelocityVector(guid)`.
    fn object_velocity_vector(&self, guid: u64) -> [f32; 3] {
        let _ = guid;
        [0.0; 3]
    }
    /// `Object.GetDistanceFrom(a, b)` — real Euclidean distance from the two objects' positions.
    fn object_distance(&mut self, a: u64, b: u64) -> f32 {
        let pa = self.object_get_position(a);
        let pb = self.object_get_position(b);
        let d = [pa[0] - pb[0], pa[1] - pb[1], pa[2] - pb[2]];
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    }
    /// `Object.IsAttached(a, b)` (`0x005D13C0`): one of the two is the RuntimePhysicalLink owner of the other.
    fn object_is_attached(&self, a: u64, b: u64) -> bool {
        let _ = (a, b);
        false
    }
    /// `Object.GetAttachedObjects(guid)`.
    fn object_attached_objects(&self, guid: u64) -> Vec<u64> {
        let _ = guid;
        Vec::new()
    }
    /// `Object.Attach(parent, [hardpoint], child)` (`0x005D1060`): `child` under `parent` at the hardpoint
    /// `pandemic_hash_m2(name)` (0 for none). A template child is instanced first. The attached guid, or
    /// `None` where the binding pushes nil.
    fn object_attach(&mut self, parent: u64, hardpoint: u32, child: u64) -> Result<Option<u64>, String> {
        let _ = (parent, hardpoint, child);
        Err("Object.Attach: this host holds no RuntimePhysicalLink relation".to_string())
    }
    /// `Object.Detach(parent, child)` (`0x005D1280`): `Some(true)` when the row came off, `Some(false)` for a
    /// missing or 0 child, `None` (nil) when `parent` is not the child's owner.
    fn object_detach(&mut self, parent: u64, child: u64) -> Result<Option<bool>, String> {
        let _ = (parent, child);
        Err("Object.Detach: this host holds no RuntimePhysicalLink relation".to_string())
    }
    /// `Object.IsTemplate(guid)`.
    fn object_is_template(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }
    /// `Object.GetCashValue(guid)`.
    fn object_cash_value(&self, guid: u64) -> i64 {
        let _ = guid;
        0
    }
    /// `Object.SetUnkillable(guid, on = true, reason)` (`0x005CE6E0`): the same on the unkillable word
    /// (`RtDamageFlags` `+0x00`).
    fn object_set_unkillable(&mut self, guid: u64, on: bool, reason: Option<&str>) {
        let _ = (guid, on, reason);
    }
    /// `Object.SetInfiniteAmmo(guid, on)` (`0x5CE7E0`): `on` defaults to true (`0x5CE865`).
    fn object_set_infinite_ammo(&mut self, guid: u64, on: bool) {
        let _ = (guid, on);
    }
    /// `Object.FadeOut(guid, duration, flag)` (`0x5CDD40`): the visual fade; the object is not removed.
    fn object_fade_out(&mut self, guid: u64, duration: f32, flag: bool) {
        let _ = (guid, duration, flag);
    }
    /// `Object.IsDisguised(guid)`.
    fn object_is_disguised(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }

    // ===== Human: humanoid stance / action / carry state (mrxutil teleport + civ/hijack scripts). =====
    /// `Human.SetState(guid, stance, action)` — the boot-relevant stance+action setter
    /// (`mrxutil.lua:314` teleport uses `("upright","idle")`). Records the humanoid's driven state.
    fn human_set_state(&mut self, guid: u64, stance: &str, action: &str) {
        let _ = (guid, stance, action);
    }
    /// `Human.DoAction(guid, action)` — trigger a one-shot humanoid action (Cower/Stand/…).
    fn human_do_action(&mut self, guid: u64, action: &str) {
        let _ = (guid, action);
    }
    /// `Human.Emote` (`args.raw` false) / `Human.PlayRawAnimation` (`0x5BD450`). True when the request was posted.
    fn human_emote(&mut self, guid: u64, name: &str, args: HumanEmoteArgs) -> bool {
        let _ = (guid, name, args);
        false
    }
    /// `Human.IsSwimming(guid)`.
    fn human_is_swimming(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }
    /// `Human.IsCarrying(guid)`.
    fn human_is_carrying(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }
    /// `Human.IsGrappling(guid)`.
    fn human_is_grappling(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }
    /// `Human.EnableWeapons`/`DisableWeapons(guid)` — whether the human may use its weapons.
    fn human_enable_weapons(&mut self, guid: u64, on: bool) {
        let _ = (guid, on);
    }
    /// Whether the human's weapons are enabled (default true).
    fn human_weapons_enabled(&self, guid: u64) -> bool {
        let _ = guid;
        true
    }
    /// `Human.SetFireLock(guid, on)` — lock the human out of firing.
    fn human_set_fire_lock(&mut self, guid: u64, on: bool) {
        let _ = (guid, on);
    }
    /// `Human.Knockdown(guid, nDuration)` (`0x5BD860`): the state `Upright` / `Knockdown`, and `nDuration` stored verbatim at
    /// RTHuman `+0x38` (`movss [eax+0x38], xmm0`, `0x5BD8F5`).
    fn human_knockdown(&mut self, guid: u64, duration: f32) {
        let _ = (guid, duration);
    }
    /// `Human.SetPreemptiveRagdoll(guid, on)`.
    fn human_set_ragdoll(&mut self, guid: u64, on: bool) {
        let _ = (guid, on);
    }
    /// Whether the human is currently knocked down / ragdolled.
    fn human_is_knocked_down(&self, guid: u64) -> bool {
        let _ = guid;
        false
    }
    /// `Human.StopGrappling(guid)` — end a grapple.
    fn human_stop_grappling(&mut self, guid: u64) {
        let _ = guid;
    }
    /// `Human.Drop(guid)` — drop whatever the human is carrying.
    fn human_drop_carried(&mut self, guid: u64) {
        let _ = guid;
    }
    /// `Human.SetJostleEnabled(guid, on)`.
    fn human_set_jostle(&mut self, guid: u64, on: bool) {
        let _ = (guid, on);
    }
    /// `Human.SetAllowCorpseCleanup(guid, on)`.
    fn human_set_corpse_cleanup(&mut self, guid: u64, on: bool) {
        let _ = (guid, on);
    }
    /// `Human.EquipWeapon`/`StowWeapon(guid)` — whether a weapon is drawn.
    fn human_set_weapon_drawn(&mut self, guid: u64, drawn: bool) {
        let _ = (guid, drawn);
    }

    // ===== Net session mode (`Net.*`). =====
    /// `Net.StartServer`/`ConnectToServer`/`EnterLobby`/`AutoServer`/`AutoClient`/`AutoLobby` — enter a
    /// session of `mode` (`"server"`/`"client"`/`"lobby"`), optionally targeting `host`.
    fn net_session_start(&mut self, mode: &str, host: Option<&str>) {
        let _ = (mode, host);
    }
    /// `Net.Stop` — leave any session (back to the offline single-player server).
    fn net_stop(&mut self) {}
    /// `Net.IsServer` — this endpoint hosts the session (default true: the SP game is its own server).
    fn net_is_server(&self) -> bool {
        true
    }
    /// `Net.IsClient` — this endpoint is a connected client.
    fn net_is_client(&self) -> bool {
        false
    }
    /// `Net.IsActive` — a network session is active (default false: offline SP).
    fn net_is_active(&self) -> bool {
        false
    }
    /// `Net.IsMultiplayer` — a real multiplayer session is running.
    fn net_is_multiplayer(&self) -> bool {
        false
    }
    /// `Net.IsLobby` — the session is in the lobby.
    fn net_is_lobby(&self) -> bool {
        false
    }
    /// `Net.GetHostName` — the connected host's name (empty offline).
    fn net_host_name(&self) -> String {
        String::new()
    }
    /// `Net.DLCGetMountPoint` — the folder the running DLC level's own files are opened from. A host that
    /// runs no DLC level has none: the call is an error, not an empty string.
    fn net_dlc_mount_point(&self) -> Result<String, String> {
        Err("this host runs no DLC level".to_string())
    }

    // ===== Object state machine + node emitters (`ObjectState.*`). =====
    /// `ObjectState.SetState(guid, state)` — set the object's state-machine state.
    fn object_sm_set_state(&mut self, guid: u64, state: &str) {
        let _ = (guid, state);
    }
    /// The object's current state-machine state (empty if none).
    fn object_sm_state(&self, guid: u64) -> String {
        let _ = guid;
        String::new()
    }
    /// `ObjectState.StartEmitter(guid, name)` — start a named node FX emitter on the object.
    fn object_start_emitter(&mut self, guid: u64, name: &str) {
        let _ = (guid, name);
    }
    /// `ObjectState.StopEmitter(guid, name)` — stop a named emitter.
    fn object_stop_emitter(&mut self, guid: u64, name: &str) {
        let _ = (guid, name);
    }
    /// `ObjectState.StartEmitter(guid, node, effect)` (`0x5D2FA0`): `0x4D28C0(guid, node, effect)`, the template named by the
    /// hash `effect` spawned at the object's node `node` and linked there. Answers nothing.
    fn object_start_emitter_at(&mut self, guid: u64, node: u32, effect: u32) {
        let _ = (guid, node, effect);
    }
    /// `ObjectState.StopEmitter(guid, node, effect)` (`0x5D3090`): `0x4D2AF0(guid, effect)`, which queues the deletion of
    /// every object linked under `guid` whose template is named by the hash `effect`; the node is read and not used.
    fn object_stop_emitter_of(&mut self, guid: u64, effect: u32) {
        let _ = (guid, effect);
    }
    /// Whether a named emitter is currently active on the object.
    fn object_emitter_active(&self, guid: u64, name: &str) -> bool {
        let _ = (guid, name);
        false
    }

    // ===== Facial animation (`Face.*`). =====
    /// `Animation.BindFaceAnimSet(guid, set)` (`0x5ADA90`): adds the FaceFX set to the actor of the entity's template;
    /// false unless the actor and the set load.
    fn face_bind_anim_set(&mut self, guid: u64, set: &str) -> bool {
        let _ = (guid, set);
        false
    }
    /// `Animation.UnbindFaceAnimSet(guid, set)` (`0x5ADC10`): takes the set off that actor; false as for the bind.
    fn face_unbind_anim_set(&mut self, guid: u64, set: &str) -> bool {
        let _ = (guid, set);
        false
    }
    /// `Animation.PlayFaceAnim(guid, name)` (`0x5ADDB0`): the facial anim of that name.
    fn face_play(&mut self, guid: u64, name: &str) {
        let _ = (guid, name);
    }
    /// The facial anim a face plays (empty if none).
    fn face_current(&self, guid: u64) -> String {
        let _ = guid;
        String::new()
    }

    // ===== Mission report (`Report.*`) — the faction reporting lifecycle. =====
    /// `Report.Init(config)` — configure the faction reporter (the report is scored against the PMC).
    fn report_init(&mut self) {}
    /// `Report.SetDelay(seconds)` — set the report delay.
    fn report_set_delay(&mut self, seconds: f32) {
        let _ = seconds;
    }
    /// `Report.Completed`/`Failed` — finalize the active report.
    fn report_finish(&mut self, success: bool) {
        let _ = success;
    }
    /// `Report.GetInfractions(reporter)` (`0x5E0720`): the reporter's record as the seven `(key, [a, b])` entries in the
    /// exe's emit order (DamagePerson, DestroyPerson, DamageObject, DestroyObject, Hijack, Trespassing, SpecialEvent):
    /// `a` is the entry's int count word as a float (`[1]`), `b` its float sum word (`[2]`, what the shipped script
    /// weights; `0x56A540` adds the amount to it and 1 to the count). `None` when no record is found: the exe returns no value.
    fn report_infractions(&self, reporter: u64) -> Option<Vec<(&'static str, [f32; 2])>> {
        let _ = reporter;
        None
    }

    // The stringly-keyed player-mode store that used to live here (`player_set_mode` / `player_mode` /
    // `player_set_mode_scalar`) is gone. It was written by 17 cfuncs and read by nothing but its own
    // tests, and its untyped shape hid a real defect: every one of the 14 boolean gates was declared
    // `|_, on: Option<bool>|`, so it read ARGUMENT 1 — the player handle — as its flag, and mlua's
    // Lua-truthiness conversion (`_ => true`) meant `SetCinematicMode(uPlayer, false)` set the gate to
    // `true`. The gates are now typed fields on `mercs2_player::PlayerObject`, reached via
    // `player_world()`.

    // ===== Seat occupancy (`Vehicle.EnterBySeatGuid`/`TransferToSeat`, `Human.ForceExitSeatNoSnap`). =====
    /// Seat a human in `seat` (a seat GUID), moving it out of any previous seat.
    fn human_enter_seat(&mut self, human: u64, seat: u64) {
        let _ = (human, seat);
    }
    /// Remove a human from its seat.
    fn human_exit_seat(&mut self, human: u64) {
        let _ = human;
    }
    /// The seat GUID a human occupies (0 = none).
    fn human_seat(&self, human: u64) -> u64 {
        let _ = human;
        0
    }
    /// `Vehicle.RestoreAmmo(weapon)` — refill the weapon's clip + reserve to capacity.
    fn weapon_restore_ammo(&mut self, weapon: u64) {
        let _ = weapon;
    }

    /// Record a music / DSP / audio-mode command (`Sound.SetReverbPreset`/…). Returns whether an
    /// engine system acted on it; `false` makes the binding say its `[unported]` line.
    fn sound_cmd(&mut self, verb: &str, args: Vec<String>) -> bool {
        let _ = (verb, args);
        false
    }

    /// Record a `Net.*` mission event (`SendEvent_Fanfare`/`TeleportPlayer`/…, presence). Returns
    /// whether an engine system acted on it; `false` makes the binding say its `[unported]` line.
    fn net_event(&mut self, verb: &str, args: Vec<String>) -> bool {
        let _ = (verb, args);
        false
    }

    /// Record a namespaced (`"Ns.Verb"`) engine command. Returns whether an engine system acted on
    /// it; `false` makes the binding say its `[unported]` line.
    fn script_cmd(&mut self, verb: &str, args: Vec<String>) -> bool {
        let _ = (verb, args);
        false
    }

    /// `Sys.FinishedShell()` (`0x5E54C0`): whether the byte `[0x1175A72]` is set. The new-game capture
    /// holds 1 there (the world loads after the front end); it starts 0.
    fn finished_shell(&self) -> bool {
        false
    }

    /// `Sys.PlayIntroMovies()` (`0x5E5F80`): the byte `[0xCFE3A9]`, the startup config's
    /// `PlayIntroMovies` key.
    fn play_intro_movies(&self) -> bool {
        true
    }

    /// `Gui.OnShellLoaded()` (`0x5B4C10` → `0x6153F0`): the shell movie finished loading; a session already signed
    /// in runs the sign-in check again by itself.
    fn gui_on_shell_loaded(&mut self) {}

    /// `Sys.RequiredAsset(sName, sType, iPriority, b)` (`0x5E51F0` → `0x4C28F0`): append the request
    /// to the game state's list, which its processor (`0x4C29C0`) serves one priority level at a
    /// time, highest first. A host without that list refuses it.
    fn required_asset(&mut self, name: &str, kind: &str, priority: i64) -> Result<(), String> {
        Err(format!("Sys.RequiredAsset({name:?}, {kind:?}, {priority}): this host has no required-asset list"))
    }

    /// `LTILibName.LTIPauseItemChanged(item)`: the option pages' `key=value` dispatcher
    /// (`FUN_005C37E0`). A host without option pages refuses it.
    fn options_item_changed(&mut self, item: &str) -> Result<(), String> {
        Err(format!("PauseItemChanged {item:?}: this host has no option pages"))
    }

    /// `LTILibName.ChangeShellState(on)` (`0x5C3740`): `[0x1175F2F]`, the menu cursor's mode in play.
    fn lti_change_shell_state(&mut self, on: bool) {
        let _ = on;
    }

    // ===== The save manager `[0x1175F30]`: `Pg.SaveGame` (`0x5A4050`) / `Pg.LoadGame` (`0x5A4520`). =====
    /// `0x5A4081..0x5A4141`: each local player's retry position (`+0x148`) from his character's place.
    fn save_retry_positions(&mut self) {}
    /// `0x5A4250`'s retry store: the packed save into `[[0xED565C]+0x40398]` when it fits the buffer.
    fn store_retry_save(&mut self, blob: Vec<u8>) -> bool {
        let _ = blob;
        false
    }
    /// `Pg.SaveGame(name)` for a name other than `retry`: the profile save (`0x5A41A8..`).
    fn save_game_profile(&mut self, name: &str) -> bool {
        let _ = name;
        true
    }
    /// `0x5A4520..0x5A471B`: the flags `+0xC3D` / `+0xC43` from the name, then the text the save named
    /// holds (put after `"return "`), `None` when there is none to read.
    fn load_game_source(&mut self, name: &str) -> Option<Vec<u8>> {
        let _ = name;
        None
    }
    /// `0x5A4440`: the reset a loaded save runs before its `LoadSingleton`.
    fn load_game_reset(&mut self) {}
    /// `Pg.LoadIsRetry` (`0x5D7E70`): the save manager's `+0xC3D`.
    fn load_is_retry(&self) -> bool {
        false
    }
    /// `Pg.ResetSingletonDone` (`0x5D4BE0`): the unloading state's wait on the master's reset ends.
    fn reset_singleton_done(&mut self) {}
    /// `Sys.SetSkipMission(name)` (`0x5E5510`): `[0x1175B38]`.
    fn sys_set_skip_mission(&mut self, name: &str) {
        let _ = name;
    }
    /// `Sys.GetSkipMission` (`0x5E54F0`): `[0x1175B38]`.
    fn sys_skip_mission(&self) -> String {
        String::new()
    }
    /// `Net.QuitGame` (`0x5C6D90`): the session's quit message (event 5 through `0x4BDE40`).
    fn net_quit_game(&mut self) {}

    /// An option page's `LTILibName` call (`LTIVideoEnter`, `LTIVideoSwitchOpt1(n)`, …) with its one
    /// argument as text when it takes one. A host without option pages refuses it.
    fn options_call(&mut self, name: &str, arg: Option<String>) -> Result<(), String> {
        Err(format!("LTILibName.{name}({arg:?}): this host has no option pages"))
    }

    /// `Graphics.Atmosphere.ChangeLineRegionSetting(region, name)`: `setting` is
    /// `pandemic_hash_m2(name)`. A host without atmosphere regions refuses it.
    fn atmosphere_change_region_setting(&mut self, region: u64, setting: u32) -> Result<(), String> {
        Err(format!("ChangeLineRegionSetting(0x{region:X}, 0x{setting:08X}): this host has no atmosphere regions"))
    }

    /// `Graphics.Atmosphere.EnableImmediatelyChangeMode(on)`. A host without atmosphere regions
    /// refuses it.
    fn atmosphere_set_immediate(&mut self, on: bool) -> Result<(), String> {
        Err(format!("EnableImmediatelyChangeMode({on}): this host has no atmosphere regions"))
    }

    /// `Graphics.SetBoundaryEffect(v)`: the live look's grain scale and ramp table. A host without
    /// atmosphere regions refuses it.
    fn atmosphere_set_boundary_effect(&mut self, v: f32) -> Result<(), String> {
        Err(format!("SetBoundaryEffect({v}): this host has no atmosphere regions"))
    }

    /// `Graphics.Atmosphere.Begin()` (PC `0x005B16D0`): the current look is copied to the staging
    /// buffer and the batch opens. A host without atmosphere regions refuses it.
    fn atmosphere_begin(&mut self) -> Result<(), String> {
        Err("Atmosphere.Begin: this host has no atmosphere regions".to_string())
    }

    /// `Graphics.Atmosphere.End(t)` (PC `0x005B16F0`): `t` is `0` when the call gives no number. A
    /// host without atmosphere regions refuses it.
    fn atmosphere_end(&mut self, t: f32) -> Result<(), String> {
        Err(format!("Atmosphere.End({t}): this host has no atmosphere regions"))
    }

    /// One typed setter or keyed setter of `Graphics.Atmosphere`. A host without atmosphere regions
    /// refuses it.
    fn atmosphere_set(&mut self, set: AtmosphereSet) -> Result<(), String> {
        Err(format!("Atmosphere setter {set:?}: this host has no atmosphere regions"))
    }

    /// `Graphics.Atmosphere.GetValue(key)`: the live look's value, `None` for a key the engine has no
    /// field of. A host without atmosphere regions refuses it.
    fn atmosphere_value(&self, key: &str) -> Result<Option<f32>, String> {
        Err(format!("Atmosphere.GetValue({key:?}): this host has no atmosphere regions"))
    }

    /// `Graphics.Atmosphere.IsInterpolating()`: the manager's `+0x18`. A host without atmosphere
    /// regions refuses it.
    fn atmosphere_is_interpolating(&self) -> Result<bool, String> {
        Err("Atmosphere.IsInterpolating: this host has no atmosphere regions".to_string())
    }
}

/// A setter of `Graphics.Atmosphere` the manager applies: the keyed ones (`Value`, `Color`) to its staging buffer
/// inside a `Begin`..`End` batch, the others to the live look outside one; inside they are dropped (`0x5B1874`).
#[derive(Clone, Debug, PartialEq)]
pub enum AtmosphereSet {
    Time(f32),
    TimeSpeed(f32),
    LightIntensity(f32),
    LightAngle(f32),
    LightModifier([f32; 3]),
    AmbientColor([f32; 3]),
    /// Six faces of three channels.
    AmbientCube([f32; 18]),
    RimColor([f32; 3]),
    Turbinity(f32),
    Inscattering(f32),
    Extinction(f32),
    BetaRay(f32),
    BetaMie(f32),
    HenyeyGreenstein(f32),
    /// `SetValue("fKey", v)`.
    Value(String, f32),
    /// `SetColorValue("uiKey", r, g, b, a)`, components 0..255.
    Color(String, [f32; 4]),
}

/// The layer operation a `Pg.*Layer` request type names. Only the three bindings call this, with
/// their own constants.
fn layer_op(op: &str) -> mercs2_core::LayerOp {
    match op {
        "Load" => mercs2_core::LayerOp::Load,
        "Reload" => mercs2_core::LayerOp::Reload,
        "Unload" => mercs2_core::LayerOp::Unload,
        other => panic!("layer request type {other:?} is not Load/Reload/Unload"),
    }
}

/// The `Priority` of `Ai.Goal`, as the script gave it (`0x5A4860`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AiPriority<'a> {
    /// None, or something that is neither a number nor a name.
    Unsaid,
    Number(f32),
    Name(&'a str),
}

/// What `Ai.TestDropZone` read (`0x5A9C81`–`0x5A9D69`), in the source block's order (`0x5A9D7E`): where, and the sizes and
/// tolerances of the search.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DropZoneRequest {
    pub location: [f32; 3],
    pub search_radius: f32,
    pub inner_radius: f32,
    pub outer_radius: f32,
    pub inner_tolerance: f32,
    pub outer_tolerance: f32,
    pub height_max: f32,
    pub water: bool,
    pub no_height_restriction: bool,
}

/// What `Ai.Goal` is told with "PathMove" (`0x5A643A`..`0x5A6673`), the names as their hashes; 0 for one that is not there.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AiPath {
    /// `Start`: "First", "Last", or "Nearest", which is also what it is without one.
    pub start: u32,
    /// `Mode`: "OneWay", "Loop", "Bounce".
    pub mode: u32,
    pub reverse: bool,
    /// `Haste`, and `Timeout`, seconds.
    pub haste: f32,
    pub timeout: f32,
}

/// A layer's resource name hash (`pandemic_hash_m2`, which case-folds; lookup `FUN_00874150`).
fn layer_hash(layer: &str) -> u32 {
    mercs2_formats::hash::pandemic_hash_m2(layer)
}

/// Shared, single-threaded handle to the engine host. The VM and the engine live on the same thread
/// (the render loop is `pollster::block_on` on main), so `Rc<RefCell<…>>` is the right sharing model —
/// no `Send` is required (and `mercs2_luac`'s `Lua` is not `Send` either).
pub type SharedHost = Rc<RefCell<dyn EngineHost>>;

/// The engine's **own** Lua bootstrap glue: the Lua source each namespace's registry row carries.
///
/// The namespace registry at `0x00DFD478` (pc-v10, `mercs2_unpacked.exe` sha256 `8c179a99…`) is 31
/// rows of `{name*, luaL_Reg*, chunk*}`; the engine registers a row's table and then runs its chunk.
/// The statements below are each row's chunk as the image holds it, the rows in registry order
/// (1 `Sys`, 2 `Pg`, 8 `Debug`, 11 `Gui`, 12 `_GuiInternal`, 15 `ObjectFilter`, 23 `VO`). They are
/// where the names the shipped scripts use without a namespace come from: bare `StringToGuid(...)`
/// and `GetGuidByName(...)`, the `Controller` button ids the action-hijack tables are built from, and
/// the `Marker` table, which is `Gui`'s marker functions under other names.
/// `VO.PRIORITY_SCRIPTED_BOUNDTIES` is the image's spelling; the scripts read
/// `VO.PRIORITY_SCRIPTED_BOUNTIES`, which nothing defines.
///
/// Three rows with a chunk are not here. Row 0 (`_SYS`) defines `import`, `dynamic_import`, `inherit`
/// and `dynamic_remove` over `_SYS._IMPORT` and its siblings, which this host's module loader
/// provides itself. Row 17 registers its table under `math` and runs `Math = math`; this crate
/// installs that table as `Math` ([`bindings`]' `math_ns`). The remaining rows' chunks are empty.
///
/// It runs **after** the bindings, not in [`PRELUDE`], because every right-hand side is a member
/// of a namespace that does not exist until `install_all` has run. A right-hand side this crate has
/// no body for assigns nil, as reading it would.
const BOOTSTRAP_GLUE: &str = r#"
_tostring = tostring; tostring = Sys.ToStringL; help = Sys.Help; StringToGuid = Sys.StringToGuid;
GetGuidByName = Pg.GetGuidByName; GetAllGuidsByName = Pg.GetAllGuidsByName; Controller = { LPad_Up = 1, LPad_Down = 2, LPad_Left = 3, LPad_Right = 4, RPad_Up = 5, RPad_Down = 6, RPad_Left = 7, RPad_Right = 8, LStick_Up = 11, LStick_Down = 12, LStick_Left = 9, LStick_Right = 10, RStick_Up = 15, RStick_Down = 16, RStick_Left = 13, RStick_Right = 14, L1 = 17, L2 = 18, L3 = 19, R1 = 20, R2 = 21, R3 = 22, LStick_LeftRight = 25, Use_Melee = 26, Use_Reload = 27 }
ASSERT = Debug.Assert; print = Debug.Printf
_G.Marker               = {}
_G.Marker.Add           = Gui._MarkerAddOld
_G.Marker.AddBlip       = Gui._MarkerAdd
_G.Marker.AddTripwire   = Gui._MarkerAddTripwire
_G.Marker.AddDisc       = Gui._MarkerAddDisc
_G.Marker.Add3D		  = Gui._MarkerAdd3D
_G.Marker.Remove        = Gui._MarkerRemove
_G.Marker.SetGroupedBlipLimit = Gui._MarkerSetBlipLimit
_G.Marker.SetLocation   = Gui._MarkerSetLocation
_G.Marker.SetColor      = Gui._MarkerSetColor
_G.Marker.SetFollowGuid = Gui._MarkerSetFollowGuid
_G.Marker.SetScale      = Gui._MarkerSetScale
_G.Marker.Pulse         = Gui._MarkerPulse
_G.Marker.HaltPulse     = Gui._MarkerHaltPulse
_GuiInternal.nVersion = 2
_OFMETATABLE = { __gc = ObjectFilter._GC, __index = ObjectFilter }
VO.PRIORITY_CINEMATIC = 0;	VO.PRIORITY_SCRIPTED_BRIEFING = 1;	VO.PRIORITY_SCRIPTED_CONTRACT = 2;	VO.PRIORITY_SCRIPTED_BOUNDTIES = 3;	VO.PRIORITY_SCRIPTED_FREEPLAY = 4;	VO.PRIORITY_CHATTER = 5;
"#;

/// The Lua-side prelude, installed before any module loads.
///
/// This **was** the 5.1→5.4 compatibility prelude. All of that is gone, because the host now runs
/// the game's own Lua 5.1.5 where every one of those names is native — verified against the
/// vendored `luaconf.h`, which enables `LUA_COMPAT_MOD`, `LUA_COMPAT_GFIND` and `LUA_COMPAT_VARARG`:
///
/// | was shimmed | corpus uses | on this VM |
/// |---|---|---|
/// | `table.getn` | 112 | native |
/// | `unpack` | 76 | native |
/// | `getfenv` / `setfenv` | 18 | native (~35 lines of `debug.getupvalue` reimplementation deleted) |
/// | `loadstring`, `table.maxn`, `math.mod`, `string.gfind` | 0 | native |
///
/// The `getfenv`/`setfenv` pair is the one worth noting: emulating 5.1 environments over 5.4's
/// `_ENV`-as-upvalue model needed the `debug` library and a scan for the right upvalue slot. Here
/// they are the VM's own, and the module loader uses `lua_setfenv` directly.
///
/// What remains is not compatibility — it is the engine's own Lua-side setup, which retail had too.
const PRELUDE: &str = r#"
-- Engine global (not a Lua stdlib function, and not defined anywhere in the script corpus — the
-- game Lua just calls it). The task framework leans on it: `MrxTask._ModuleLoaded` asserts the
-- module resolved, `_AddChild` asserts the child name is unique. Retail is a dev-build assert, so a
-- failure is a loud log line rather than a hard error — killing the VM here would be *less*
-- faithful, not more.
if ASSERT == nil then
  function ASSERT(v, sMsg)
    if not v then
      if Debug and Debug.Printf then
        Debug.Printf("ASSERT FAILED: " .. tostring(sMsg or "(no message)"))
      end
    end
    return v
  end
end

-- Pandemic engine math extension used across the resident scripts (MrxFactionManager, gunships,
-- airstrikes, island fortress, …): `math.randi(n)` = random integer in [1,n]; `math.randi(a,b)` =
-- [a,b]. Guarded against an empty interval (n<1 / a>b) so a degenerate call returns the low bound
-- instead of erroring (`math.random` rejects an empty range). NOT a 5.1 compat alias — an engine cfunc.
if not math.randi then
  function math.randi(a, b)
    local lo, hi
    if b then lo, hi = a, b else lo, hi = 1, a end
    if hi < lo then return lo end
    return math.random(lo, hi)
  end
end
-- `Math` is the engine's capitalized math namespace (a superset of Lua `math`); the scripts use both
-- `math.randi` and `Math.randi`. Alias it to the standard library (+ our extension) when it isn't a
-- real table, so `Math.floor`/`Math.random`/`Math.randi`/… all resolve.
if type(Math) ~= "table" or type(Math.floor) ~= "function" then Math = math end
if not Math.randi then Math.randi = math.randi end

-- `Math` is the engine's capitalized math namespace (a superset of Lua `math`); the scripts use both
-- `math.randi` and `Math.randi`. Alias it to the standard library (+ our extension) when it isn't a
-- real table, so `Math.floor`/`Math.random`/`Math.randi`/… all resolve.
if type(Math) ~= "table" or type(Math.floor) ~= "function" then Math = math end
if not Math.randi then Math.randi = math.randi end
"#;

/// The engine's module bootstrap: the exe's chunk at `0xBB4EE0` (`import`, `dynamic_import`,
/// `inherit`, `dynamic_remove` over the `_SYS` hooks), after two hooks written in Lua here:
///
/// - `_SYS._MODULEINDEX` (`0x5AEB90`), the `__index` of every module env: each base of the env's
///   inherit list `[2]` in order (a non-raw read, so each base's own chain), the first non-nil wins,
///   then the globals, read raw (`0x5AEC9A`): the bring-up auto-stub layer ([`AUTOSTUB_LUA`]) sits on
///   the globals' metatable and does not answer a module's read of an engine table this build lacks.
/// - `_SYS._GETFENV(level)` (`0x5AE160`): the env of the function `level` levels above its caller.
///   Retail differs from `getfenv` where this does not follow it: a level with no frame gives nil
///   (here an error), and an env's `__fenv` field replaces the env.
const MODULE_BOOTSTRAP: &str = r#"
function _SYS._GETFENV(level) return getfenv(level + 1) end
function _SYS._MODULEINDEX(t, key)
  local bases = rawget(t, 2)
  if bases ~= nil then
    local i = 1
    local base = rawget(bases, i)
    while base ~= nil do
      local v = base[key]
      if v ~= nil then return v end
      i = i + 1
      base = rawget(bases, i)
    end
  end
  return rawget(_G, key)
end
_G._MODULES = {}; _MODULESMETATABLE = { __index = _SYS._MODULEINDEX };
function _G.import(module) return _SYS._IMPORT(getfenv(2), module); end;
function _G.dynamic_import(module, callbackfunc, callbackdata) return _SYS._DYNAMIC_IMPORT(_SYS._GETFENV(2) or _G, module, callbackfunc, callbackdata); end;
function _G.inherit(module) return _SYS._INHERIT(getfenv(2), module); end;
function _G.dynamic_remove(module) return _SYS._DYNAMIC_REMOVE(_SYS._GETFENV(2), module); end;
"#;

/// Bring-up auto-stub layer (opt-in). Installs a `_G` metatable so a read of an as-yet-unimplemented
/// Capitalized global (an engine binding table the game Lua expects) resolves to a logged no-op stub
/// — indexable AND callable, recursively — instead of erroring. Lets the real import cascade complete;
/// every stubbed name is reported to `__stub_note` (a reimpl-side Surface-B binding trace). Lowercase
/// misses stay `nil` (normal semantics).
const AUTOSTUB_LUA: &str = r#"
local function makestub(path)
  return setmetatable({}, {
    __index = function(_, k) __stub_note(path .. "." .. tostring(k)); return makestub(path .. "." .. tostring(k)) end,
    __call  = function(_, ...) __stub_note("call:" .. path); return nil end,
  })
end
setmetatable(_G, {
  __index = function(_, k)
    if type(k) == "string" and string.match(k, "^%u") then
      __stub_note("global:" .. k)
      local s = makestub(k)
      rawset(_G, k, s)
      return s
    end
    return nil
  end,
})
"#;

/// One script resource (`{name hash, 0x42498680}`) as the loader reads it (`0x59CF90`): its INFO
/// name, its DEPS and its chunk, source or LuaQ bytecode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptResource {
    /// The INFO name: the bare lowercase script name, `_MODULES[name]` and the env's `[1]`.
    pub name: String,
    /// The DEPS entries: one name hash per literal `import`/`inherit` call, in call order, duplicates
    /// kept.
    pub deps: Vec<u32>,
    /// INFO's inherit count (`+0x2A`): whether state 2 gives the env its inherit list `[2]`.
    pub inherits: u8,
    pub chunk: Vec<u8>,
}

impl ScriptResource {
    /// The resource retail's compiler makes of Lua `source` named `name`: DEPS lists the literal
    /// `import`/`inherit` calls of the compiled chunk ([`mercs2_formats::script_meta::deps_of`], the
    /// rule that reproduces every retail DEPS chunk). A source that does not compile is an error.
    pub fn from_source(name: &str, source: &str) -> Result<Self, String> {
        let luaq = mercs2_luac::compile(source, &format!("@{name}")).map_err(|e| format!("{name}: {e}"))?;
        let deps = mercs2_formats::script_meta::deps_of(&luaq).map_err(|e| format!("{name}: {e}"))?;
        let inherits = u8::try_from(deps.iter().filter(|d| d.inherit).count()).map_err(|_| format!("{name}: more than 255 inherit calls"))?;
        Ok(ScriptResource {
            name: name.to_ascii_lowercase(),
            deps: deps.iter().map(|d| d.hash).collect(),
            inherits,
            chunk: source.as_bytes().to_vec(),
        })
    }
}

/// An archive block a script resource's chunk lives in: `(archive index in the mounted stack, block
/// index)`.
pub type ScriptBlock = (usize, u16);

/// The DEPS of every script of one block, by name hash, as its container stores them.
pub type BlockDeps = Box<dyn Fn(ScriptBlock) -> Result<HashMap<u32, Vec<u32>>, String>>;

/// Which block each script resource lives in, the scripts of each block and their DEPS: the engine
/// parses every script of a block it makes resident (`0x59CF90`), so each DEPS entry of each of them
/// holds a reference, and a script released to no reference is destroyed or kept by its block.
#[derive(Default)]
pub struct ScriptBlocks {
    of: HashMap<u32, ScriptBlock>,
    members: HashMap<ScriptBlock, Vec<u32>>,
    deps: Option<BlockDeps>,
}

impl ScriptBlocks {
    /// The blocks of `rows`, `(script name hash, its block)`, a hash listed twice keeping its first
    /// block; `deps` reads a block's DEPS.
    pub fn new(rows: impl IntoIterator<Item = (u32, ScriptBlock)>, deps: BlockDeps) -> Self {
        let mut b = ScriptBlocks { deps: Some(deps), ..ScriptBlocks::default() };
        for (hash, block) in rows {
            if let std::collections::hash_map::Entry::Vacant(v) = b.of.entry(hash) {
                v.insert(block);
                b.members.entry(block).or_default().push(hash);
            }
        }
        b
    }

    /// The DEPS of every script of `block` (its members), in member order.
    fn block_deps(&self, block: ScriptBlock) -> Result<Vec<(u32, Vec<u32>)>, String> {
        let read = self.deps.as_ref().ok_or("the script blocks have no DEPS reader")?;
        let mut all = read(block)?;
        self.members(block)
            .iter()
            .map(|m| all.remove(m).map(|d| (*m, d)).ok_or_else(|| format!("block {block:?} holds no DEPS for its script 0x{m:08X}")))
            .collect()
    }

    /// The block the script `hash` lives in.
    pub fn block_of(&self, hash: u32) -> Option<ScriptBlock> {
        self.of.get(&hash).copied()
    }

    /// Every script of `block`, in the order the rows listed them.
    pub fn members(&self, block: ScriptBlock) -> &[u32] {
        self.members.get(&block).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn is_empty(&self) -> bool {
        self.of.is_empty()
    }
}

/// Where the loader finds a script resource, by name hash.
enum ModuleSource {
    /// name hash of the lowercased file stem → (that stem, the source path).
    Files(HashMap<u32, (String, PathBuf)>),
    /// name hash → the resource, `None` when no archive holds one (the shipped scripts in the game's
    /// WADs).
    Fetch(Box<dyn Fn(u32) -> Result<Option<ScriptResource>, String>>),
}

/// One script resource the loader holds.
struct Resource {
    name: String,
    deps: Vec<u32>,
    inherits: u8,
    /// The chunk until the resource is ready (`0x59CF0B` frees the bytecode at state 5).
    chunk: Option<Vec<u8>>,
    /// The module env, from state 2 (`registry[+0x40]`).
    env: Option<Table>,
}

/// The module loader: the script resources, the engine's queue and stepper over them
/// ([`mercs2_formats::script_loader::ScriptQueue`]) and `dynamic_import`'s request table. Held behind
/// an `Rc` and captured by the `_SYS` closures.
struct Loader {
    source: ModuleSource,
    /// Every resource read so far, by name hash; a hash the source holds no script for is absent.
    resources: RefCell<HashMap<u32, Resource>>,
    queue: mercs2_formats::script_loader::ScriptQueue,
    /// `dynamic_import`'s request table: 128 slots, the first free one taken (`FUN_005A1ED0`, table at
    /// `obj+0x28`, stride `0x18`). See [`DynamicImport`].
    dynamic: RefCell<Vec<Option<DynamicImport>>>,
    /// The block of every script, from the mounted archives; empty for a source that has none.
    blocks: RefCell<ScriptBlocks>,
    /// Each resource's class-3 reference count (`+0x12`), by name hash — a DEPS entry no archive
    /// holds included (`0x59CF90` creates it). See [`Loader::release`].
    refs: RefCell<HashMap<u32, u32>>,
    /// The resources released to no reference whose `Deinit` ran (flag `0x40`).
    released: RefCell<std::collections::HashSet<u32>>,
    /// Each importer's `dynamic_import` children (`+0x20`, count `+0x29`; `0x59C820`): `(target,
    /// count)`, a slot emptied when its count drops to 0, the array growing two slots at a time.
    edges: RefCell<HashMap<u32, Vec<Option<(u32, u8)>>>>,
    /// The blocks parsed, with each script's DEPS ([`Loader::parse_block`]).
    parsed: RefCell<HashMap<ScriptBlock, Vec<(u32, Vec<u32>)>>>,
}

/// The slots of `dynamic_import`'s request table: `FUN_005A1ED0` scans `i < 0x80`.
pub const DYNAMIC_IMPORT_SLOTS: usize = 128;

/// One `dynamic_import` request waiting in its slot.
///
/// `_SYS._DYNAMIC_IMPORT` (`0x005AE580`) hashes the name, asks the stream manager for the `script`
/// asset (`FUN_00874150`, type `0x42498680`), stores the request in the first free slot and returns
/// only whether a slot was free; it runs neither the module nor the callback. The script update
/// (`FUN_005A2BC0`, from `FUN_005A1890` before the event pump) first walks the queue, then the
/// dispatcher (`0x005A1FA0`; read in the x360 twin `0x8230A838`, whose PC body is SecuROM-veiled)
/// goes over the slots in index order: a slot whose script is ready runs `_SYS._IMPORT(env, name)`
/// and then the callback as `fCallback(unpack(tData), mModule)`, a slot whose script no archive holds
/// calls the callback with `nil`, each freeing its slot after the call; a slot whose script is
/// resident but not ready queues it (`0x823063A0`), for the next walk.
struct DynamicImport {
    name: String,
    /// The importer's env: the dispatcher binds the module into it (`_SYS._IMPORT(importerEnv, module)`).
    importer: Table,
    callback: Option<mercs2_luac::rt::Function>,
    args: Option<Table>,
}

impl Loader {
    fn new(roots: &[PathBuf]) -> Self {
        let mut index = HashMap::new();
        for root in roots {
            index_lua_files(root, &mut index);
        }
        let by_hash = index.into_iter().map(|(stem, path)| (pandemic_hash_m2(&stem), (stem, path))).collect();
        Self::with_source(ModuleSource::Files(by_hash))
    }

    fn with_source(source: ModuleSource) -> Self {
        Loader {
            source,
            resources: RefCell::new(HashMap::new()),
            queue: mercs2_formats::script_loader::ScriptQueue::default(),
            dynamic: RefCell::new((0..DYNAMIC_IMPORT_SLOTS).map(|_| None).collect()),
            blocks: RefCell::new(ScriptBlocks::default()),
            refs: RefCell::new(HashMap::new()),
            released: RefCell::new(std::collections::HashSet::new()),
            edges: RefCell::new(HashMap::new()),
            parsed: RefCell::new(HashMap::new()),
        }
    }

    /// Whether a script resource named by `hash` exists, reading it from the source the first time.
    ///
    /// The first script of a block read parses the block ([`Self::parse_block`]); a script with no
    /// block counts its own DEPS references when read.
    fn exists(&self, hash: u32) -> LuaResult<bool> {
        if self.resources.borrow().contains_key(&hash) {
            return Ok(true);
        }
        let block = self.blocks.borrow().block_of(hash);
        if let Some(block) = block {
            self.parse_block(block)?;
        }
        self.read_one(hash, block.is_none())
    }

    /// `0x59CF90` over every script of a block made resident: each DEPS entry of each of them,
    /// duplicates included, adds one class-3 reference to the script it names. Once per block until
    /// the block is destroyed.
    fn parse_block(&self, block: ScriptBlock) -> LuaResult<()> {
        if self.parsed.borrow().contains_key(&block) {
            return Ok(());
        }
        let deps = self.blocks.borrow().block_deps(block).map_err(rt_err)?;
        {
            let mut refs = self.refs.borrow_mut();
            for d in deps.iter().flat_map(|(_, d)| d) {
                *refs.entry(*d).or_insert(0) += 1;
            }
        }
        self.parsed.borrow_mut().insert(block, deps);
        Ok(())
    }

    /// Read the one resource `hash`, counting its DEPS references when `count_deps`; false when the
    /// source holds none.
    fn read_one(&self, hash: u32, count_deps: bool) -> LuaResult<bool> {
        let found = match &self.source {
            ModuleSource::Files(index) => match index.get(&hash) {
                Some((stem, path)) => {
                    let src = std::fs::read_to_string(path).map_err(|e| rt_err(format!("{stem}: {e}")))?;
                    Some(ScriptResource::from_source(stem, &src).map_err(rt_err)?)
                }
                None => None,
            },
            ModuleSource::Fetch(fetch) => fetch(hash).map_err(rt_err)?,
        };
        let Some(r) = found else { return Ok(false) };
        if count_deps {
            let mut refs = self.refs.borrow_mut();
            for &d in &r.deps {
                *refs.entry(d).or_insert(0) += 1;
            }
        }
        self.resources
            .borrow_mut()
            .insert(hash, Resource { name: r.name, deps: r.deps, inherits: r.inherits, chunk: Some(r.chunk), env: None });
        Ok(true)
    }

    /// The class-3 reference count of `hash`.
    fn refs(&self, hash: u32) -> u32 {
        self.refs.borrow().get(&hash).copied().unwrap_or(0)
    }

    /// One class-3 reference more (`0x59C4E0` with `+1`, or the AddRef `0x59C650` when `requeue`):
    /// the AddRef also clears a released script's flag `0x40` and queues it again, so its `Init` runs
    /// once more (its env and globals survived the `Deinit`; its body does not run again).
    fn add_ref(&self, hash: u32, requeue: bool) -> LuaResult<()> {
        *self.refs.borrow_mut().entry(hash).or_insert(0) += 1;
        if requeue && self.released.borrow_mut().remove(&hash) {
            self.queue(hash)?;
        }
        Ok(())
    }

    /// One class-3 reference less (`0x59C4E0` with `-1`). At none left, the stream manager's release
    /// (`0x873F80` → `0x59C6B0` → `0x59C730`) runs the module's `Deinit` and sets it back to state 3
    /// ([`Self::deinit`]); then, with all its counts at 0, it is destroyed when its block's `_P000`
    /// chunk is not loaded (x360 `0x82846098`: `FUN_828479f0(res) == 0` and the archive's status nibble
    /// of that block, `FUN_828483d8`, is not 3). The loader takes a block as loaded while any of its
    /// scripts holds a reference (INFERRED: the new-game capture holds none of the four HUD layouts of
    /// `guilayouts_P000_Q3`, which `MrxGuiManager._SetupMasterLayouts` releases, and holds
    /// `wiftutorialboat` of `scripts_vz_P000_Q3` at state 3); then every script of the block is
    /// destroyed ([`Self::destroy_block`]). Only class-3 references are counted: no script takes another
    /// class.
    fn release(&self, lua: &Lua, hash: u32) -> LuaResult<()> {
        let left = {
            let mut refs = self.refs.borrow_mut();
            let n = refs.get_mut(&hash).filter(|n| **n > 0).ok_or_else(|| {
                rt_err(format!("release of the script 0x{hash:08X}, which holds no reference"))
            })?;
            *n -= 1;
            *n
        };
        if left > 0 {
            return Ok(());
        }
        let block = self.blocks.borrow().block_of(hash).ok_or_else(|| {
            rt_err(format!(
                "the script 0x{hash:08X} was released to no reference, and the module source names no block \
                 for it: whether it is destroyed cannot be decided"
            ))
        })?;
        self.deinit(hash)?;
        let members = self.blocks.borrow().members(block).to_vec();
        if members.iter().all(|&m| self.refs(m) == 0) {
            self.destroy_block(lua, block)?;
        }
        Ok(())
    }

    /// `0x649CC0`: `Deinit(env)` through `0x5A0DB0` (read through the env's `__index`, called when a
    /// function), then flag `0x40` and state 5 → 3 (`0x649D20`), off the queue. Only a ready module is
    /// handled as the exe does: `Deinit` runs only while the module's env is built (state 2 or past, the
    /// registry ref is > 0), and the flag and the fall to state 3 happen only from state 5; a release
    /// below that changes nothing but the count.
    fn deinit(&self, hash: u32) -> LuaResult<()> {
        let state = self.queue.state(hash);
        if state < 2 || state == mercs2_formats::script_loader::FAILED {
            return Ok(());
        }
        if let Some(env) = self.env(hash) {
            if let Ok(deinit) = env.get::<mercs2_luac::rt::Function>("Deinit") {
                crate::attribution::call_attributed::<()>(&deinit, env.clone(), "Module.Deinit")?;
            }
        }
        if state == 5 {
            self.queue.release(hash);
            self.released.borrow_mut().insert(hash);
        }
        Ok(())
    }

    /// Destroy every script of a block whose scripts hold no reference (`+0x2C(3)`, x360
    /// `0x82846098`): its env leaves `_MODULES` (`0x5A35F0`), the loader forgets it, and each DEPS entry
    /// releases one reference of the script it names (INFERRED: the one the parse added). A later read
    /// parses it anew; its next load builds a fresh env and runs its body again.
    fn destroy_block(&self, lua: &Lua, block: ScriptBlock) -> LuaResult<()> {
        let parsed = self.parsed.borrow_mut().remove(&block).expect("a released script's block was parsed");
        let members: Vec<u32> = parsed.iter().map(|(m, _)| *m).collect();
        let mut children = Vec::new();
        for (m, deps) in parsed {
            if self.edges.borrow().get(&m).is_some_and(|e| e.iter().any(Option::is_some)) {
                return Err(rt_err(format!("the script 0x{m:08X} is destroyed with dynamic_import children: their release is not read")));
            }
            self.edges.borrow_mut().remove(&m);
            if let Some(r) = self.resources.borrow_mut().remove(&m) {
                if r.env.is_some() {
                    let modules: Table = lua.globals().get("_MODULES")?;
                    modules.raw_set(r.name.as_str(), mercs2_luac::rt::Value::Nil)?;
                }
            }
            self.queue.forget(m);
            self.refs.borrow_mut().remove(&m);
            self.released.borrow_mut().remove(&m);
            children.extend(deps.into_iter().filter(|d| !members.contains(d)));
        }
        for c in children {
            self.release(lua, c)?;
        }
        Ok(())
    }

    /// Read `hash` and every resource its DEPS reach. A DEPS entry no source holds is an error: retail
    /// creates an empty resource for it (`0x59CF90`), which never loads, so its importer would wait
    /// for it forever.
    fn read_closure(&self, hash: u32) -> LuaResult<()> {
        let mut todo = vec![hash];
        let mut seen = std::collections::HashSet::new();
        while let Some(h) = todo.pop() {
            if !seen.insert(h) {
                continue;
            }
            if !self.exists(h)? {
                return Err(rt_err(format!("script 0x{h:08X} is in no mounted archive")));
            }
            let (name, deps) = {
                let res = self.resources.borrow();
                let r = &res[&h];
                (r.name.clone(), r.deps.clone())
            };
            for d in deps {
                if !self.exists(d)? {
                    return Err(rt_err(format!(
                        "script {name}'s DEPS name 0x{d:08X}, which no mounted archive holds; the engine would leave {name} unloaded"
                    )));
                }
                todo.push(d);
            }
        }
        Ok(())
    }

    /// The DEPS children of a resource read already.
    fn deps(&self, hash: u32) -> Vec<u32> {
        self.resources.borrow().get(&hash).map(|r| r.deps.clone()).unwrap_or_default()
    }

    /// `0x59CD30`: queue `hash` and its DEPS closure.
    fn queue(&self, hash: u32) -> LuaResult<()> {
        self.read_closure(hash)?;
        self.queue.queue(hash, &|h| self.deps(h));
        Ok(())
    }

    /// The handler of the state a resource climbs to (`0x59CD70`'s switch).
    fn run_stage(&self, lua: &Lua, stage: mercs2_formats::script_loader::Stage, hash: u32) -> LuaResult<()> {
        use mercs2_formats::script_loader::Stage;
        match stage {
            Stage::Env => self.build_env(lua, hash),
            Stage::Body => {
                let (name, chunk, env) = {
                    let res = self.resources.borrow();
                    let r = &res[&hash];
                    (r.name.clone(), r.chunk.clone().expect("a resource below state 5 holds its chunk"), r.env.clone().expect("state 2 built the env"))
                };
                lua.load(&chunk).set_name(format!("@{name}")).set_environment(env).exec()
            }
            Stage::Init => {
                // `0x5A0DB0`: `env.Init(env)` when `Init` is a function, read through the env's
                // `__index` (`lua_getfield`).
                let env = self.resources.borrow()[&hash].env.clone().expect("state 2 built the env");
                if let Ok(init) = env.get::<mercs2_luac::rt::Function>("Init") {
                    crate::attribution::call_attributed::<()>(&init, env.clone(), "Module.Init")?;
                }
                // State 5 frees the bytecode (`0x59CF0B`).
                self.resources.borrow_mut().get_mut(&hash).expect("read").chunk = None;
                Ok(())
            }
        }
    }

    /// State 2 (`0x5A30D0` → `0x246B5A0`): `_MODULES[name]` when it exists, else a new table stored
    /// there; `env._THIS = env`, `env[1] = name`, `setmetatable(env, _MODULESMETATABLE)`, `env[2] = {}`
    /// when the script makes an `inherit` call.
    fn build_env(&self, lua: &Lua, hash: u32) -> LuaResult<()> {
        let (name, inherits) = {
            let res = self.resources.borrow();
            let r = &res[&hash];
            (r.name.clone(), r.inherits)
        };
        let modules: Table = lua.globals().get("_MODULES")?;
        let env = match modules.raw_get::<Option<Table>>(name.as_str())? {
            Some(t) => t,
            None => {
                let t = lua.create_table()?;
                modules.raw_set(name.as_str(), t.clone())?;
                t
            }
        };
        env.raw_set("_THIS", env.clone())?;
        env.raw_set(1, name.as_str())?;
        let mt: Table = lua.globals().get("_MODULESMETATABLE")?;
        let _ = env.set_metatable(Some(mt));
        if inherits > 0 {
            env.raw_set(2, lua.create_table()?)?;
        }
        self.resources.borrow_mut().get_mut(&hash).expect("read").env = Some(env);
        Ok(())
    }

    /// `0x5A2BC0`: walk the queue, then the dispatcher (`0x5A1FA0`).
    fn pump(&self, lua: &Lua) -> LuaResult<()> {
        self.queue.walk(&|h| self.deps(h), &mut |stage, h| self.run_stage(lua, stage, h))?;
        self.dispatch_dynamic()
    }

    /// The resource named by an importer env's `[1]` (`rawgeti(env, 1)`), `None` when `env` is no
    /// table or has no `[1]`.
    fn importer_of(env: &Value) -> LuaResult<Option<u32>> {
        let Value::Table(t) = env else { return Ok(None) };
        Ok(match t.raw_get::<Value>(1)? {
            Value::String(s) => Some(pandemic_hash_m2(&s.to_string_lossy())),
            Value::Nil => None,
            other => return Err(rt_err(format!("an importer env whose [1] is {other:?}, not a module name"))),
        })
    }

    /// `0x59C820`: the importer's edge to `target`. An edge it has counts up and adds a reference
    /// (`0x59C4E0`, `+1`); a new one takes the first empty slot (the array grows by two when none is
    /// empty) at count 1, and adds a reference — through the AddRef when the target is released, which
    /// queues it again.
    fn add_edge(&self, importer: u32, target: u32) -> LuaResult<()> {
        let existing = {
            let mut edges = self.edges.borrow_mut();
            let slots = edges.entry(importer).or_default();
            if let Some((_, n)) = slots.iter_mut().flatten().find(|(t, _)| *t == target) {
                *n = n.checked_add(1).ok_or_else(|| rt_err(format!("dynamic_import edge 0x{importer:08X} → 0x{target:08X} past 255")))?;
                true
            } else {
                let at = match slots.iter().position(Option::is_none) {
                    Some(i) => i,
                    None => {
                        slots.extend([None, None]);
                        slots.len() - 2
                    }
                };
                slots[at] = Some((target, 1));
                false
            }
        };
        self.add_ref(target, !existing)
    }

    /// `_SYS._DYNAMIC_REMOVE`'s release (x360 `0x82306198`): the importer's edge to `target` counts
    /// down, its slot emptied at 0 where every string key of the importer env whose pandemic hash is
    /// the target's is set to nil (`0x8230BBF8`; PC `0x5A37E0`), then one reference of the target is
    /// released ([`Self::release`]). No edge: nothing.
    fn remove_edge(&self, lua: &Lua, importer_env: &Table, importer: u32, target: u32) -> LuaResult<()> {
        let mut clear = false;
        {
            let mut edges = self.edges.borrow_mut();
            let Some(slot) = edges.get_mut(&importer).and_then(|s| s.iter_mut().find(|e| e.is_some_and(|(t, _)| t == target))) else {
                return Ok(());
            };
            let (_, n) = slot.as_mut().expect("found above");
            *n -= 1;
            if *n == 0 {
                *slot = None;
                clear = true;
            }
        }
        if clear {
            let mut keys = Vec::new();
            for pair in importer_env.pairs::<Value, Value>() {
                if let (Value::String(k), _) = pair? {
                    if pandemic_hash_m2(&k.to_string_lossy()) == target {
                        keys.push(k);
                    }
                }
            }
            for k in keys {
                importer_env.raw_set(k, Value::Nil)?;
            }
        }
        self.release(lua, target)
    }

    /// `_SYS._DYNAMIC_IMPORT`: queue `name` in the first free slot; false when all 128 are taken.
    fn request_dynamic(&self, importer: Table, name: String, callback: Option<mercs2_luac::rt::Function>, args: Option<Table>) -> bool {
        let mut slots = self.dynamic.borrow_mut();
        let Some(slot) = slots.iter_mut().find(|s| s.is_none()) else { return false };
        *slot = Some(DynamicImport { name, importer, callback, args });
        true
    }

    /// The dispatcher (`0x8230A838`), slot by slot in index order, reading each slot as it gets there:
    /// a request a callback makes lands in the first free slot and is seen by this loop only if that
    /// slot lies ahead.
    fn dispatch_dynamic(&self) -> LuaResult<()> {
        for index in 0..DYNAMIC_IMPORT_SLOTS {
            let Some((name, hash, importer)) =
                self.dynamic.borrow()[index].as_ref().map(|r| (r.name.clone(), pandemic_hash_m2(&r.name), r.importer.clone()))
            else {
                continue;
            };
            let module = if !self.exists(hash)? {
                // A name no archive holds: the placeholder resource is failed, the callback gets nil.
                println!("[script] dynamic_import({name}): no script resource in any mounted archive; its callback receives nil");
                None
            } else if self.queue.state(hash) == 5 {
                self.bind(&importer, &name, hash)?;
                self.resources.borrow()[&hash].env.clone()
            } else {
                // Resident, not ready: queued for the next walk.
                self.queue(hash)?;
                continue;
            };
            // The slot stays taken while the callback runs and is freed after (`*puVar8 = 0`), so a
            // request the callback makes takes another slot.
            let (callback, args) = {
                let slots = self.dynamic.borrow();
                let r = slots[index].as_ref().expect("checked above");
                (r.callback.clone(), r.args.clone())
            };
            if let Some(cb) = callback {
                let mut vals: Vec<mercs2_luac::rt::Value> = match args {
                    Some(t) => t.sequence_values::<mercs2_luac::rt::Value>().collect::<LuaResult<_>>()?,
                    None => Vec::new(),
                };
                vals.push(module.map_or(mercs2_luac::rt::Value::Nil, mercs2_luac::rt::Value::Table));
                crate::attribution::call_handler(&cb, mercs2_luac::rt::Variadic::from_iter(vals), "DynamicImport.Callback");
            }
            self.dynamic.borrow_mut()[index] = None;
        }
        Ok(())
    }

    /// How many `dynamic_import` requests wait in the table.
    fn dynamic_pending(&self) -> usize {
        self.dynamic.borrow().iter().filter(|s| s.is_some()).count()
    }

    /// A resource's module env: built at state 2, `None` before (`registry[+0x40]` is then -1).
    fn env(&self, hash: u32) -> Option<Table> {
        self.resources.borrow().get(&hash).and_then(|r| r.env.clone())
    }

    /// `_SYS._IMPORT`'s store (`0x5AE2D0`): `rawset(importer, name, <module env>)`, nil when the
    /// module's env was never built.
    fn bind(&self, importer: &Table, name: &str, hash: u32) -> LuaResult<()> {
        match self.env(hash) {
            Some(env) => importer.raw_set(name, env),
            None => importer.raw_set(name, mercs2_luac::rt::Value::Nil),
        }
    }

    /// `_SYS._IMPORT` (`0x5AE2D0`): bind `name`'s module into the importer's env; nothing runs and
    /// nothing is returned. A name with no script resource is an error (retail reads `[NULL+0x40]` and
    /// crashes, `0x5AE372`).
    fn import(&self, importer: &Table, name: &str) -> LuaResult<()> {
        let hash = pandemic_hash_m2(name);
        if !self.exists(hash)? {
            return Err(rt_err(format!("import(\"{name}\"): no script resource in any mounted archive")));
        }
        self.bind(importer, name, hash)
    }

    /// `_SYS._INHERIT` (`0x5AE3B0`): append the base's env to the caller env's inherit list `[2]`
    /// (`luaL_ref`, so in call order, duplicates again) and store it in the caller env under `base`;
    /// a base whose env was never built appends nothing and stores nil. A base with no script resource
    /// is an error (retail crashes, `0x5AE451`), and so is a caller env without the list (its INFO
    /// counts no inherit call).
    fn inherit(&self, env: &Table, base: &str) -> LuaResult<()> {
        let hash = pandemic_hash_m2(base);
        if !self.exists(hash)? {
            return Err(rt_err(format!("inherit(\"{base}\"): no script resource in any mounted archive")));
        }
        let Some(base_env) = self.env(hash) else {
            return env.raw_set(base, mercs2_luac::rt::Value::Nil);
        };
        let list: Table = env
            .raw_get::<Option<Table>>(2)?
            .ok_or_else(|| rt_err(format!("inherit(\"{base}\") from an env with no inherit list: its script's INFO counts no inherit call")))?;
        // `luaL_ref` with no freed ref: the slot after `#list`.
        list.push(base_env.clone())?;
        env.raw_set(base, base_env)
    }
}

fn rt_err(msg: impl Into<String>) -> mercs2_luac::rt::Error {
    mercs2_luac::rt::Error::RuntimeError(msg.into())
}

/// The net object's client slot count (`0x700AFA`: `cmp bl,0x40`).
pub const NET_CLIENT_SLOTS: u8 = 0x40;

/// `0x00700AB0` (`eax` = the net object): for each of the [`NET_CLIENT_SLOTS`] client slots in use, call the slot's
/// virtual method `+0x14` with an 8-byte message block whose bytes are zero except the one at `+4`, which holds the slot
/// index (`0x700AD0..0x700AE7`: `al ^= (al ^ bl) & 0x7F` on a zero byte). `Player.RemoveAllBoundary`'s server path
/// reaches it through `0x6A4AB0`.
pub fn net_send_to_clients(host: &mut dyn EngineHost) {
    for slot in 0..NET_CLIENT_SLOTS {
        if host.net_client_slot_in_use(slot) {
            let byte = 0u8;
            let mut message = [0u8; 8];
            message[4] = byte ^ ((byte ^ slot) & 0x7F);
            host.net_client_send(slot, message);
        }
    }
}

/// The engine's Lua script host.
pub struct ScriptHost {
    lua: Lua,
    loader: Rc<Loader>,
}

/// The part of the loader an ObjectScript's activation begin and poll use, which run outside any Lua call
/// (`0x66C1F0`, `0x66C280`): a cloneable handle, so the streaming world can hold it.
#[derive(Clone)]
pub struct ScriptRefs {
    loader: Rc<Loader>,
}

impl ScriptRefs {
    /// The begin's request (`0x66C1F0`: `0x873F20(key, 3)`, find or create, AddRef). False when no archive holds
    /// the script: the activation is cancelled (`0x66C249`).
    pub fn request(&self, hash: u32) -> LuaResult<bool> {
        if !self.loader.exists(hash)? {
            return Ok(false);
        }
        self.loader.add_ref(hash, true)?;
        Ok(true)
    }

    /// The poll (`0x66C280`): true at state 5; a state of 1 or less (the nibble is signed, a failed script's `F`
    /// is -1) queues the script (`0x59CD30`) and answers false; a resource the loader does not hold answers false.
    pub fn ready(&self, hash: u32) -> LuaResult<bool> {
        if !self.loader.exists(hash)? {
            return Ok(false);
        }
        let s = self.loader.queue.state(hash);
        if s == 5 {
            return Ok(true);
        }
        if s <= 1 || s == mercs2_formats::script_loader::FAILED {
            self.loader.queue(hash)?;
        }
        Ok(false)
    }
}

impl ScriptHost {
    /// Build a host whose `import`/`inherit` resolve module names against `roots` (recursively indexed
    /// `.lua` files — e.g. `crates/mercs2_script/corpus/mercs2-luacd/src`). Installs the prelude and the module system.
    pub fn new(roots: Vec<PathBuf>) -> LuaResult<Self> {
        Self::with_loader(Loader::new(&roots))
    }

    /// Build a host whose script resources come from `fetch(name hash)` — `None` when no archive holds
    /// one; e.g. the shipped scripts read out of the game's WADs.
    pub fn with_module_source(fetch: impl Fn(u32) -> Result<Option<ScriptResource>, String> + 'static) -> LuaResult<Self> {
        Self::with_loader(Loader::with_source(ModuleSource::Fetch(Box::new(fetch))))
    }

    fn with_loader(loader: Loader) -> LuaResult<Self> {
        // All stdlibs incl. `debug`. This host runs TRUSTED decompiled game Lua, so the unsafe `debug`
        // library is acceptable.
        // The full 5.1 standard library, `debug`/`io`/`os` included. Same set retail opened, and
        // the corpus calls into `os.*` (22 sites) and `io.*` (19).
        let lua = Lua::new()?;
        lua.load(PRELUDE).set_name("@prelude").exec()?;

        let loader = Rc::new(loader);

        // The `_SYS` hooks the engine's bootstrap chunk wraps ([`MODULE_BOOTSTRAP`]).
        let sys = lua.create_table()?;
        let imp = loader.clone();
        sys.set("_IMPORT", lua.create_function(move |_, (env, name): (Table, String)| imp.import(&env, &name))?)?;
        let inh = loader.clone();
        sys.set("_INHERIT", lua.create_function(move |_, (env, name): (Table, String)| inh.inherit(&env, &name))?)?;

        // `_SYS._DYNAMIC_IMPORT(env, name [, fCallback [, tArgs]])` (`0x005AE580`): take a slot and
        // answer whether one was free. The callback is called as `fCallback(unpack(tArgs), mModule)` by
        // the script update's dispatcher ([`ScriptHost::pump_scripts`]). `MrxTask.Activate` drives the
        // whole task-instantiation chain through it (`dynamic_import(tConfig.sModuleName,
        // self._ModuleLoaded, {self})` → `_ModuleLoaded(self, mModule)`), so the arg-then-module order is
        // load-bearing. The importer is the resource the env's `[1]` names (`0x5AE580` → `0x59C820`,
        // which keeps its edge to the module and adds the module's reference); an env without one is
        // an error (retail dereferences NULL, v1.1 AV `0x59C81A`). The dispatcher binds into the
        // importer's env.
        let dimp = loader.clone();
        sys.set(
            "_DYNAMIC_IMPORT",
            lua.create_function(move |_, (env, name, cb, args): (Value, String, Option<mercs2_luac::rt::Function>, Option<Table>)| {
                let importer = Loader::importer_of(&env)?
                    .ok_or_else(|| rt_err(format!("dynamic_import(\"{name}\") from an env that names no module ([1] is nil)")))?;
                if !dimp.exists(importer)? {
                    return Err(rt_err(format!("dynamic_import(\"{name}\") from the module 0x{importer:08X}, which no archive holds")));
                }
                let target = pandemic_hash_m2(&name);
                dimp.exists(target)?;
                dimp.add_edge(importer, target)?;
                let Value::Table(importer_env) = env else { unreachable!("importer_of names a module only for a table") };
                Ok(dimp.request_dynamic(importer_env, name, cb, args))
            })?,
        )?;

        // `_SYS._DYNAMIC_REMOVE(env, nameOrModule)` (`0x5AEA50`, read in the x360 twin `0x82316830`):
        // a name string or number, or a module table (its `[1]`). `MrxTask.Cleanup` passes the name
        // *string*, `MrxGuiCinematic.SubtitleImportCallback` (resident/mrxguicinematic.lua:153) the
        // module *table*. The importer is the resource the env's `[1]` names; an env that names none,
        // or a name no resource has, removes nothing ([`Loader::remove_edge`]).
        let drem = loader.clone();
        sys.set(
            "_DYNAMIC_REMOVE",
            lua.create_function(move |lua, (env, target): (Value, Value)| {
                let name = match target {
                    Value::String(s) => s.to_string_lossy(),
                    Value::Number(n) => n.to_string(),
                    Value::Table(t) => match t.raw_get::<Value>(1)? {
                        Value::String(s) => s.to_string_lossy(),
                        other => return Err(rt_err(format!("dynamic_remove of a table whose [1] is {other:?}, not a module name"))),
                    },
                    other => return Err(rt_err(format!("dynamic_remove of {other:?}: neither a module name nor a module"))),
                };
                let Some(importer) = Loader::importer_of(&env)? else { return Ok(()) };
                let target = pandemic_hash_m2(&name);
                if !drem.resources.borrow().contains_key(&importer) || !drem.refs.borrow().contains_key(&target) {
                    return Ok(());
                }
                let Value::Table(importer_env) = env else { unreachable!("importer_of names a module only for a table") };
                drem.remove_edge(lua, &importer_env, importer, target)
            })?,
        )?;
        lua.globals().set("_SYS", sys)?;
        lua.load(MODULE_BOOTSTRAP).set_name("@module_bootstrap").exec()?;

        Ok(ScriptHost { lua, loader })
    }

    /// A host with no module roots — for unit tests / bindings-only use.
    pub fn bare() -> LuaResult<Self> {
        Self::new(Vec::new())
    }

    /// Install the engine binding tables backed by `host`. Idempotent-ish: call once after `new`.
    ///
    /// The surface is modular: one file per engine namespace under [`bindings`], each declaring its
    /// required cfunc surface and installing this build's real/stub bodies. All 1094 required cfuncs
    /// are installed and callable; the ones still lacking a real engine-backed body are the "stubs
    /// remaining" tally (see [`Self::register_engine_reported`] / [`bindings::coverage_json`]). The
    /// `Mrx*` modules are *game* Lua and come from the corpus via `import`, not from here.
    pub fn register_engine(&self, host: SharedHost) -> LuaResult<()> {
        self.register_engine_reported(host).map(|_| ())
    }

    /// Like [`Self::register_engine`], but returns the per-namespace [`bindings::NsCoverage`] so the
    /// coverage gate can measure "N stubs remaining" across the whole binding surface. Installing is a
    /// side effect (globals are set); the returned records are pure data.
    pub fn register_engine_reported(&self, host: SharedHost) -> LuaResult<Vec<NsCoverage>> {
        let cov = bindings::install_all(&self.lua, &host)?;
        // The engine's own bootstrap glue runs AFTER the namespaces exist — it aliases members of them
        // into `_G`. See [`BOOTSTRAP_GLUE`].
        self.lua.load(BOOTSTRAP_GLUE).set_name("@bootstrap_glue").exec()?;
        // Install the host as the target for `[mod-crash]` attribution — see `attribution.rs`.
        // Every subsequent `Function::call_attr(...)` in this crate emits through it; without
        // this, callers of `call_attr` still work but the crash log lines are dropped. Called
        // last so a registration that fails does not leave a partially-wired attribution sink.
        attribution::set_active_host(host);
        Ok(cov)
    }

    /// Install the lenient bring-up auto-stub layer ([`AUTOSTUB_LUA`]): reads of unimplemented
    /// Capitalized engine binding tables resolve to logged no-op stubs so the real import cascade
    /// completes. Every stubbed name is inserted into `sink` — the reimpl-side Surface-B binding trace
    /// telling us exactly which bindings the real scripts touch. Call AFTER `register_engine` so the
    /// real bindings take precedence; stubs only fill the gaps.
    pub fn enable_autostub(
        &self,
        sink: Rc<RefCell<std::collections::BTreeSet<String>>>,
    ) -> LuaResult<()> {
        let note = self.lua.create_function(move |_, name: String| {
            sink.borrow_mut().insert(name);
            Ok(())
        })?;
        self.lua.globals().set("__stub_note", note)?;
        self.lua.load(AUTOSTUB_LUA).set_name("@autostub").exec()?;
        Ok(())
    }

    /// Access the underlying VM (for advanced wiring / tests).
    pub fn lua(&self) -> &Lua {
        &self.lua
    }

    /// Queue the script `name` and its DEPS closure (`0x59CD30`), the way the engine queues a boot
    /// script or a requested one: the next [`Self::pump_scripts`] runs them.
    pub fn queue_script(&self, name: &str) -> LuaResult<()> {
        self.loader.queue(pandemic_hash_m2(name))
    }

    /// Give the loader the block of every script ([`ScriptBlocks`]), before it reads any.
    pub fn set_script_blocks(&self, blocks: ScriptBlocks) -> LuaResult<()> {
        if !self.loader.resources.borrow().is_empty() {
            return Err(rt_err("the script blocks are set before the loader reads a script"));
        }
        *self.loader.blocks.borrow_mut() = blocks;
        Ok(())
    }

    /// The engine's request for the script `name` (`0x873F20(key, 3)`: find or create, AddRef): one
    /// reference more, queuing it again when it was released. A name no source holds is an error.
    pub fn add_script_ref(&self, name: &str) -> LuaResult<()> {
        let hash = pandemic_hash_m2(name);
        if !self.loader.exists(hash)? {
            return Err(rt_err(format!("{name}: no script resource in any mounted archive")));
        }
        self.loader.add_ref(hash, true)
    }

    /// The class-3 reference count of the script `name` (`+0x12`).
    pub fn script_refs(&self, name: &str) -> u32 {
        self.loader.refs(pandemic_hash_m2(name))
    }

    /// Whether the loader holds the script `name`: read and not destroyed.
    pub fn script_held(&self, name: &str) -> bool {
        self.loader.resources.borrow().contains_key(&pandemic_hash_m2(name))
    }

    /// Whether the script `name` was released to no reference and its `Deinit` ran (flag `0x40`).
    pub fn script_released(&self, name: &str) -> bool {
        self.loader.released.borrow().contains(&pandemic_hash_m2(name))
    }

    /// The loader state of the script `name`: 1 parsed (or never read), 2 env built, 3 body ran,
    /// 5 ready.
    pub fn script_state(&self, name: &str) -> u8 {
        self.loader.queue.state(pandemic_hash_m2(name))
    }

    /// The scripts waiting in the queue, head first, by name hash.
    pub fn queued_scripts(&self) -> Vec<u32> {
        self.loader.queue.queued()
    }

    /// The pass the script `name` was last stepped in (`+0x48`), `None` when it never was.
    pub fn script_stamp(&self, name: &str) -> Option<u64> {
        self.loader.queue.stamp(pandemic_hash_m2(name))
    }

    /// A tool's way to have a module: queue `name` and walk the queue (no `dynamic_import`
    /// dispatch) until it is ready and return its env (`_MODULES[name]`). Nothing is bound: the engine
    /// reaches a module by name through its env, as `0x5A0CC0` does. A walk that leaves it short of
    /// ready with nothing advancing is an error, as is a name no source holds.
    pub fn load_module(&self, name: &str) -> LuaResult<Table> {
        let hash = pandemic_hash_m2(name);
        self.loader.queue(hash)?;
        while self.loader.queue.state(hash) != 5 {
            let was = (self.loader.queue.states(), self.loader.queue.queued());
            self.loader.queue.walk(&|h| self.loader.deps(h), &mut |stage, h| self.loader.run_stage(&self.lua, stage, h))?;
            if (self.loader.queue.states(), self.loader.queue.queued()) == was {
                return Err(rt_err(format!("load_module(\"{name}\"): the queue stopped advancing at state {}", self.loader.queue.state(hash))));
            }
        }
        Ok(self.loader.env(hash).expect("a ready script has its env"))
    }

    /// The script update (`FUN_005A2BC0`): walk the queue — every queued script stepped, its env,
    /// body and `Init` run as its DEPS allow — then the `dynamic_import` dispatcher (`0x005A1FA0`).
    /// The engine calls this once per script update, before the layer poll and the event pump, as
    /// `FUN_005A1890` does.
    pub fn pump_scripts(&self) -> LuaResult<()> {
        self.loader.pump(&self.lua)
    }

    /// How many `dynamic_import` requests are waiting: retail's loading state waits for none
    /// (`FUN_005A1D90`).
    pub fn dynamic_imports_pending(&self) -> usize {
        self.loader.dynamic_pending()
    }

    /// The loader's reference side an ObjectScript's activation drives ([`ScriptRefs`]).
    pub fn script_refs_handle(&self) -> ScriptRefs {
        ScriptRefs { loader: self.loader.clone() }
    }

    /// The call of a module function an ObjectScript makes (`0x5A0CC0`, reached from `0x5A0F10`): the script
    /// `hash`'s module must be at state 3 or past and hold a reference (`0x5A0C30`), else nothing is called. The
    /// function is read from the module's env through its index chain (the bases, then `_G`); undefined is skipped.
    /// It is called as `name(args..., env)` with the env a hidden last argument, and its error is returned for the
    /// caller to drop (`0x675E08..0x675E2C`). `Ok(true)` when the function ran.
    pub fn call_object_script(&self, hash: u32, name: &str, args: Vec<Value>) -> LuaResult<bool> {
        if self.loader.queue.state(hash) < 3 || self.loader.queue.state(hash) == mercs2_formats::script_loader::FAILED || self.loader.refs(hash) == 0 {
            return Ok(false);
        }
        let Some(env) = self.loader.env(hash) else { return Ok(false) };
        let Ok(f) = env.get::<mercs2_luac::rt::Function>(name) else { return Ok(false) };
        let mut all = args;
        all.push(Value::Table(env));
        f.call::<()>(mercs2_luac::rt::Variadic::from_iter(all))?;
        Ok(true)
    }

    /// The INFO name of the script `hash` while the loader holds it.
    pub fn script_name(&self, hash: u32) -> Option<String> {
        self.loader.resources.borrow().get(&hash).map(|r| r.name.clone())
    }

    /// `0x665F10` through the stream manager's release (`0x873F80`): one class-3 reference of the script `hash`
    /// less, its `Deinit` and the module's fall to state 3 at none left ([`Loader::release`]).
    pub fn release_object_script(&self, hash: u32) -> LuaResult<()> {
        self.loader.release(&self.lua, hash)
    }
    /// Execute a source chunk in the global environment (for boot glue / tests).
    pub fn exec(&self, src: &str, name: &str) -> LuaResult<()> {
        self.lua.load(src).set_name(name.to_string()).exec()
    }

    /// Evaluate a source chunk and return a typed result.
    pub fn eval<T: mercs2_luac::rt::FromLuaMulti>(&self, src: &str) -> LuaResult<T> {
        self.lua.load(src).eval()
    }

    /// Fire the `GameStateChange` handlers waiting on `(state, phase)` — the engine's world-load state
    /// machine calls this (via the resident pump) to advance the `MrxState` chain when a requested game
    /// state reaches that phase.
    pub fn fire_state_change(&self, state: &str, phase: &str) -> LuaResult<()> {
        crate::bindings::event::fire_game_state_change(&self.lua, state, phase)
    }

    /// Fire GUI event `event`'s handlers registered for `owner` (`None` = all) with `args` after
    /// their own callback args. Returns how many ran.
    pub fn fire_gui_event(
        &self,
        event: crate::bindings::event::GuiEvent,
        owner: Option<u64>,
        args: &[crate::bindings::event::GuiArg],
    ) -> LuaResult<usize> {
        crate::bindings::event::fire_gui_event(&self.lua, event, owner, args)
    }

    /// The owners with a handler registered for GUI `event`.
    pub fn gui_owners(&self, event: crate::bindings::event::GuiEvent) -> Vec<u64> {
        crate::bindings::event::gui_owners(&self.lua, event)
    }

    /// Run GUI `event`'s checker for `owner`: each registered handler posts only when `observe`
    /// (given that handler's last record) returns something different from the record.
    pub fn check_gui_event(
        &self,
        event: crate::bindings::event::GuiEvent,
        owner: u64,
        observe: &mut dyn FnMut(&[u32]) -> crate::bindings::event::GuiObservation,
    ) -> LuaResult<usize> {
        crate::bindings::event::check_gui_event(&self.lua, event, owner, observe)
    }

    /// Run GUI `event`'s update for `owner`: each registered handler's record is changed in place by
    /// `update`, which says whether the handler is posted to, and `payload` makes the arguments it is
    /// posted with from the record (`GuiReticleUpdate`, `GuiWeaponEquippedUpdate`).
    pub fn update_gui_event(
        &self,
        event: crate::bindings::event::GuiEvent,
        owner: u64,
        update: &mut dyn FnMut(&mut Vec<u32>) -> Result<crate::bindings::event::GuiTick, String>,
        payload: &mut dyn FnMut(&[u32]) -> Result<Vec<crate::bindings::event::GuiArg>, String>,
    ) -> LuaResult<usize> {
        crate::bindings::event::check_gui_update(&self.lua, event, owner, update, payload)
    }

    /// Dispatch every engine-side callback the host has queued this tick — the counterpart to the
    /// `fire_*` entry points above, for callbacks the *engine* completes rather than the script.
    ///
    /// Call once per frame, after the event pump. Covers:
    /// * **HUD** — movie end callbacks (`Hud.SetMovieEndCallback`), which also advances movie playback.
    /// * **Player** — boundary / PDA / satellite / disguise / join-leave callbacks.
    ///
    /// Both registries retain the real `mercs2_luac::rt::Function`, which is the whole point: these verbs used to
    /// go through `record_all`, whose `stringify_arg` maps `Value::Function` → `""`, so the closures
    /// were destroyed at registration and pushed into a Vec nothing drained.
    pub fn pump_callbacks(&self, host: &SharedHost, dt: f32) -> LuaResult<()> {
        // One pump's own failure does not keep the others from running; the first is returned.
        let hud = crate::bindings::hud::pump_hud_callbacks(&self.lua, host, dt);
        let sound = crate::bindings::sound::pump_bank_callbacks(&self.lua, host);
        let vo = crate::bindings::vo::pump_vo_callbacks(&self.lua, host);
        let player = crate::bindings::player::pump_player_callbacks(&self.lua, host);
        hud.and(sound).and(vo).and(player)
    }

    /// Run the Flash event handler `callback` now, as a movie's FSCommand does inside the action that
    /// sends it.
    pub fn fire_flash_now(&self, callback: u32, param: Option<String>) -> LuaResult<()> {
        crate::bindings::hud::fire_flash(&self.lua, callback, param)
    }

    /// Fire the `ObjectDeath` handlers registered for `guid`, with the death record's two words (`0x005F19B0`).
    pub fn fire_object_death(&self, guid: u64, word4: u32, word8: u32) -> LuaResult<()> {
        crate::bindings::event::fire_object_death(&self.lua, guid, word4, word8)
    }

    /// An order `Ai.Goal` gave is over: its `Callback` runs ([`crate::bindings::ai::fire_order_over`]).
    pub fn fire_order_over(&self, guid: u64, handle: u32, done: bool) -> LuaResult<()> {
        crate::bindings::ai::fire_order_over(&self.lua, guid, handle, done)
    }

    /// A drop-zone request ended: the callback `Ai.TestDropZone` queued with `callback` runs with `(found, x, y, z)`
    /// ([`crate::bindings::ai::fire_drop_zone`]).
    pub fn fire_drop_zone(&self, callback: (i32, i32), found: bool, at: [f32; 3]) -> LuaResult<()> {
        crate::bindings::ai::fire_drop_zone(&self.lua, callback, found, at)
    }

    /// Fire the `ObjectInSeat` handlers matching `(occupant, vehicle, seat, action)` — the engine calls
    /// this when a character takes (`action = "e"`) or leaves (`"x"`) a seat. `seat` is a real seat
    /// code (`"d"`/`"p"`); the `"a"` wildcard belongs to the filter, never to the event.
    pub fn fire_object_in_seat(
        &self,
        occupant: u64,
        vehicle: u64,
        seat: &str,
        action: &str,
    ) -> LuaResult<()> {
        crate::bindings::event::fire_object_in_seat(&self.lua, occupant, vehicle, seat, action)
    }

    /// Fire the `ObjectWinched` handlers for the winch's post `{owner, cargo, kind}` (1 attach, 2 detach).
    pub fn fire_object_winched(&self, owner: u64, cargo: u64, kind: u32) -> LuaResult<usize> {
        crate::bindings::event::fire_object_winched(&self.lua, owner, cargo, kind)
    }

    /// Fire the `HumanStateTransition` handlers a record of the transition queue passes
    /// ([`crate::bindings::event::fire_human_state_transition`]).
    pub fn fire_human_state_transition(&self, rec: crate::bindings::event::TransitionRecord) -> LuaResult<()> {
        crate::bindings::event::fire_human_state_transition(&self.lua, rec)
    }

    /// Fire the `HumanActionComplete` handlers a message `{guid, event, _}` of the AI ring passes
    /// ([`crate::bindings::event::fire_human_action_complete`]).
    pub fn fire_human_action_complete(&self, guid: u32, event: u32) -> LuaResult<()> {
        crate::bindings::event::fire_human_action_complete(&self.lua, guid, event)
    }

    /// The chooser `0x4B30B0` for one player, once a frame: the nearest action of the store (`0x017BFF18`) in range of `at`
    /// (`None`: a player with no transform), and the call of `SetContextActionMessage(label, player)` with the answer
    /// (`0x4B3AEF`). Answers the object whose action is shown.
    /// `owner` is the player's guid, the widget owner the line is looked up under (`GetWidgetByNameAndOwner`); `player` is
    /// the character the chooser measures from.
    pub fn context_frame(&self, player: u64, owner: u64, controlling: bool, at: Option<[f32; 3]>, position: &dyn Fn(u64) -> Option<[f32; 3]>) -> LuaResult<Option<u64>> {
        use crate::bindings::context_action as ca;
        let store = ca::shared(&self.lua);
        let (chosen, plan) = {
            let mut s = store.borrow_mut();
            let chosen = match at.filter(|_| !controlling) {
                Some(at) => ca::choose(&mut s, player, at, position).map(|r| (r.object, r.label.clone())),
                None => None,
            };
            let plan = ca::plan_message(&mut s, player, controlling, chosen.as_ref().map(|c| c.1.as_str()));
            (chosen, plan)
        };
        if let Some(label) = plan {
            ca::send_message(&self.lua, self.loader.env(pandemic_hash_m2("MrxGuiHudMelee")), label.as_deref(), owner)?;
        }
        Ok(chosen.map(|c| c.0))
    }

    /// The label setter `0x6A0C40` for one player once a tick: `kind` (0 none) and `target` as the use query hands them,
    /// `name` the target's name hash (the record `0x17BD768`). A change of kind or target removes the old line and adds the
    /// new one with the kind as the priority (`0x4B2BA0`, `0x4B2AD0`); no change does nothing. A kind with no label
    /// text of its own sends a nil label, as the exe's `ebx = 0` does (`0x6A0C95`).
    pub fn prompt_frame(&self, owner: u64, kind: u32, target: u64, name: Option<u32>) -> LuaResult<()> {
        use crate::bindings::context_action as ca;
        let calls = ca::shared(&self.lua).borrow_mut().prompt_step(owner, kind, target);
        let module = || self.loader.env(pandemic_hash_m2("MrxGuiHudMelee"));
        if let Some(old) = calls.remove {
            ca::send_prompt(&self.lua, module(), None, owner, Some(old))?;
        }
        if let Some(kind) = calls.add {
            let label = ca::prompt_label(kind, name);
            ca::send_prompt(&self.lua, module(), label.as_deref(), owner, Some(kind))?;
        }
        Ok(())
    }

    /// Fire the `ContextAction` handlers of `(player, object)`; how many ran.
    pub fn fire_context_action(&self, player: u64, object: u64) -> LuaResult<usize> {
        crate::bindings::event::fire_context_action(&self.lua, player, object)
    }

    /// Restart this VM's random sequence from `seed` — the one state behind `Math.randi`/`Math.randf`
    /// and `math.random` (see [`bindings::ScriptRng`]). Every VM starts at
    /// [`bindings::DEFAULT_RNG_SEED`]; the same seed and the same calls give the same draws.
    pub fn set_rng_seed(&self, seed: u64) {
        bindings::script_rng(&self.lua).reseed(seed);
    }

    /// `Sys.MainTime`: the sim-time tick counter in seconds (see [`bindings::ScriptClock`]).
    pub fn game_time(&self) -> f64 {
        bindings::script_clock(&self.lua).now()
    }

    /// The frame step's tick counters `[0xDCBAD4]` and `[0xDCBAE8]` this frame, which every `Sys` time binding
    /// reads from now on.
    pub fn drive_clock(&self, main_ticks: u32, real_ticks: u32) {
        bindings::script_clock(&self.lua).drive(main_ticks, real_ticks);
    }

    /// Advance the `TimerRelative` handlers by `dt` seconds (the engine's per-tick `Event.__pump`).
    /// Poll the layer request tracker (`Pg.__flush_layer_loads`): fire the callback of every
    /// `Pg.LoadLayer`/`ReloadLayer`/`UnloadLayer` request that has completed (`FUN_005A28F0`). Called
    /// from the engine with no Lua frame above it, as retail's script update calls it.
    pub fn poll_layer_requests(&self) -> LuaResult<()> {
        let pg: Table = self.lua.globals().get("Pg")?;
        let flush: mercs2_luac::rt::Function = pg.get("__flush_layer_loads")?;
        crate::attribution::call_attributed::<()>(&flush, (), "Pg.PollLayerRequests")
    }

    pub fn pump_events(&self, dt: f32) -> LuaResult<()> {
        let ev: Table = self.lua.globals().get("Event")?;
        let pump: mercs2_luac::rt::Function = ev.get("__pump")?;
        // `Event.__pump` fires script-authored `Event.TimerRelative` callbacks in a loop; each
        // callback is attribution-wrapped at its own site inside `bindings::event::pump`, so
        // this outer call routes any error the pump-driver itself raises (bad state) rather
        // than a script's own throw.
        crate::attribution::call_attributed::<()>(&pump, dt, "Event.Pump")
    }

    /// How many event handlers are still registered. Tooling only — a script that re-registers on each
    /// stream-in without `Event.Delete`ing on stream-out shows up as a count that climbs every cycle.
    pub fn live_event_handles(&self) -> usize {
        crate::bindings::event::live_handle_count(&self.lua)
    }
}

/// Recursively index `*.lua` files under `dir` by lowercased file stem → path. First writer wins on a
/// collision (roots earlier in the list take precedence).
fn index_lua_files(dir: &Path, out: &mut HashMap<String, PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            index_lua_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("lua") {
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                out.entry(stem.to_ascii_lowercase()).or_insert(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `NAMESPACES` is a `pub` const inside the `bindings` module but not re-exported at the crate
    // root (only in-crate consumers — `stubs`, this test — need it). Pull it in explicitly.
    use super::bindings::NAMESPACES;

    /// An `EngineHost` that records what the bindings called, for assertions.
    #[derive(Default)]
    struct RecordingHost {
        logs: Vec<String>,
        /// Every `Pg.Spawn`'s arguments.
        spawns: Vec<SpawnArgs>,
        /// Every `Pg.SpawnFromCamera`'s arguments.
        camera_spawns: Vec<CameraSpawnArgs>,
        /// Every `Pg.FindPointFromCamera`'s arguments.
        find_points: Vec<CameraPointArgs>,
        names: Vec<(u64, String)>,
        positions: Vec<(u64, [f32; 3])>,
        yaws: Vec<(u64, f32)>,
        teleports: Vec<[f32; 3]>,
        next_guid: u64,
        guids: Rc<RefCell<mercs2_core::GuidMap>>,
        /// Every drop-zone request queued, with its callback pair.
        drop_zones: Rc<RefCell<Vec<(DropZoneRequest, (i32, i32))>>>,
        /// Every emitter call: the call, the guid, then the words it was given.
        emitters: Vec<(&'static str, u64, Vec<u32>)>,
    }
    impl EngineHost for RecordingHost {
        fn object_start_emitter(&mut self, guid: u64, name: &str) {
            self.emitters.push(("start_name", guid, vec![name.len() as u32]));
        }
        fn object_start_emitter_at(&mut self, guid: u64, node: u32, effect: u32) {
            self.emitters.push(("start", guid, vec![node, effect]));
        }
        fn object_stop_emitter_of(&mut self, guid: u64, effect: u32) {
            self.emitters.push(("stop", guid, vec![effect]));
        }
        fn ai_test_drop_zone(&mut self, ask: &DropZoneRequest, callback: (i32, i32)) -> u32 {
            let mut d = self.drop_zones.borrow_mut();
            d.push((*ask, callback));
            d.len() as u32
        }
        fn log(&mut self, _source: &str, msg: &str) {
            self.logs.push(msg.to_string());
        }
        fn guids(&self) -> Rc<RefCell<mercs2_core::GuidMap>> {
            self.guids.clone()
        }
        fn object_activation_state(&self, guid: u64) -> Option<u8> {
            self.guids.borrow().state(u32::try_from(guid).ok()?)
        }
        fn object_has_ai_row(&self, _guid: u64) -> bool {
            false
        }
        fn object_ai_agent_live(&self, _guid: u64) -> bool {
            false
        }
        fn object_physics_owner_links(&self, _guid: u64) -> Option<usize> {
            None
        }
        /// This host keeps no HibernationControl rows, so every key takes the default (`DAT_00DFDB5C`).
        fn object_hibernation_distance(&self, _guid: u64) -> f32 {
            -1.0
        }
        fn get_level_name(&self) -> String {
            "vz".to_string()
        }
        fn start_with_resources(&self) -> bool {
            true
        }
        fn guid_by_name(&mut self, _name: &str) -> u64 {
            0 // "not yet spawned" → binding returns nil, so `if not uGuid` takes the Spawn path
        }
        fn pg_spawn(&mut self, spawn: &SpawnArgs) -> Result<u64, String> {
            self.next_guid += 1;
            self.spawns.push(spawn.clone());
            Ok(self.next_guid)
        }
        fn pg_spawn_from_camera(&mut self, spawn: &CameraSpawnArgs) -> Result<u64, String> {
            self.camera_spawns.push(spawn.clone());
            self.next_guid += 1;
            Ok(self.next_guid)
        }
        fn pg_find_point_from_camera(&mut self, point: &CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
            self.find_points.push(point.clone());
            Ok(None)
        }
        fn object_set_name(&mut self, guid: u64, name: &str) {
            self.names.push((guid, name.to_string()));
        }
        fn object_set_position(&mut self, guid: u64, pos: [f32; 3]) {
            self.positions.push((guid, pos));
        }
        fn object_set_yaw(&mut self, guid: u64, yaw: f32) {
            self.yaws.push((guid, yaw));
        }
        fn teleport_hero(&mut self, pos: [f32; 3]) {
            self.teleports.push(pos);
        }
    }

    fn host_with_bindings() -> ScriptHost {
        let sh = ScriptHost::bare().unwrap();
        sh.register_engine(Rc::new(RefCell::new(RecordingHost::default()))).unwrap();
        sh
    }

    /// `Ai.TestDropZone` (`0x5A9B90`): the designator's table is queued with every field and answers true; a Water that
    /// is no boolean, a missing number or a Location that is no table answers false; a numeric string reads as its number;
    /// the answer goes to the callback as (found, x, y, z), once.
    #[test]
    fn test_drop_zone_reads_its_table_and_answers_through_the_callback() {
        let sh = ScriptHost::bare().unwrap();
        let host = RecordingHost::default();
        let queued = host.drop_zones.clone();
        sh.register_engine(Rc::new(RefCell::new(host))).unwrap();
        let t = |extra: &str| format!("return Ai.TestDropZone({{Callback = function(f, x, y, z) got = {{f, x, y, z}} end, Location = {{1, '2', 3}}, InnerRadius = 3, InnerHeightTolerance = 2, OuterRadius = 13, OuterHeightTolerance = 10.5, HeightMax = 24, SearchRadius = '6'{extra}}})");
        assert!(sh.eval::<bool>(&t("")).unwrap(), "nil Water reads as false");
        assert!(!sh.eval::<bool>(&t(", Water = 1")).unwrap(), "a Water that is no boolean fails the read");
        assert!(sh.eval::<bool>(&t(", Water = true, NoHeightRestriction = 7")).unwrap(), "NoHeightRestriction's read may fail");
        assert!(!sh.eval::<bool>("return Ai.TestDropZone({Callback = print, Location = {0, 0, 0}})").unwrap(), "missing numbers");
        assert!(!sh.eval::<bool>("return Ai.TestDropZone({Callback = print, Location = 5, InnerRadius = 1, InnerHeightTolerance = 1, OuterRadius = 1, OuterHeightTolerance = 1, HeightMax = 1, SearchRadius = 1})").unwrap());
        assert!(!sh.eval::<bool>("return Ai.TestDropZone()").unwrap());
        let q = queued.borrow().clone();
        assert_eq!(q.len(), 2);
        let (ask, cb) = q[0];
        assert_eq!(ask, DropZoneRequest { location: [1.0, 2.0, 3.0], search_radius: 6.0, inner_radius: 3.0, outer_radius: 13.0, inner_tolerance: 2.0, outer_tolerance: 10.5, height_max: 24.0, water: false, no_height_restriction: false });
        assert!(q[1].0.water && !q[1].0.no_height_restriction);
        sh.fire_drop_zone(cb, true, [4.0, 5.0, 6.0]).unwrap();
        assert_eq!(sh.eval::<(bool, f32, f32, f32)>("return got[1], got[2], got[3], got[4]").unwrap(), (true, 4.0, 5.0, 6.0));
        sh.exec("got = nil", "@t").unwrap();
        sh.fire_drop_zone(cb, false, [0.0; 3]).unwrap();
        assert!(sh.eval::<bool>("return got == nil").unwrap(), "a callback runs once");
    }

    /// `Sys` time is the tick counters: a VM nobody drives counts them on `Event.__pump(dt)`, each pump's
    /// fraction of a tick dropped (`0x4C1762..0x4C1782`), and elapsed time is ticks · `[0xF800AC]` in f32.
    #[test]
    fn sys_time_is_the_tick_counter_the_pump_advances() {
        let sh = host_with_bindings();
        let t0: f64 = sh.eval("return Sys.MainTime()").unwrap();
        assert_eq!(t0, 0.0, "a fresh VM has seen no ticks");
        sh.exec("__stamp = Sys.MainTimeStamp()", "@t").unwrap();
        sh.pump_events(0.5).unwrap();
        sh.pump_events(0.010_05).unwrap();
        let (main, elapsed, real): (f64, f64, f64) = sh
            .eval("return Sys.MainTime(), Sys.TimeStampGetElapsed(__stamp), Sys.RealTime()")
            .unwrap();
        let expected = f64::from(1530.0f32 * bindings::SECONDS_PER_TICK);
        assert_eq!((main, elapsed, real), (expected, expected, expected));
        assert_eq!(sh.game_time(), expected);
    }

    /// `Sys.TimeStampMark` sets the stamp to its counter in place (`0x5E57E0`); a stamp of the real counter reads
    /// the real counter; the engine's drive replaces the pump's count.
    #[test]
    fn a_marked_stamp_restarts_and_the_engine_drives_the_counters() {
        let sh = host_with_bindings();
        sh.exec("__m = Sys.MainTimeStamp() __r = Sys.RealTimeStamp()", "@t").unwrap();
        sh.drive_clock(3000, 6000);
        sh.pump_events(0.5).unwrap();
        let (m, r): (f64, f64) = sh.eval("return Sys.TimeStampGetElapsed(__m), Sys.TimeStampGetElapsed(__r)").unwrap();
        assert_eq!((m, r), (f64::from(3000.0f32 * bindings::SECONDS_PER_TICK), f64::from(6000.0f32 * bindings::SECONDS_PER_TICK)));
        sh.exec("Sys.TimeStampMark(__m)", "@t").unwrap();
        let (m, n): (f64, Option<f64>) = sh.eval("return Sys.TimeStampGetElapsed(__m), Sys.TimeStampGetElapsed(5)").unwrap();
        assert_eq!((m, n), (0.0, None));
    }

    /// `math.random` and `Math.randi` draw from one per-VM state: two VMs give the same sequence, and
    /// `set_rng_seed` restarts it.
    #[test]
    fn math_random_is_per_vm_and_seeded() {
        const DRAWS: &str = "local t = {} for i = 1, 8 do t[#t+1] = math.random(1, 1000) end \
                             t[#t+1] = Math.randi(1, 1000) t[#t+1] = math.randi(5) return t";
        let seq = |sh: &ScriptHost| -> Vec<i64> {
            let t: mercs2_luac::rt::Table = sh.eval(DRAWS).unwrap();
            t.sequence_values::<i64>().map(Result::unwrap).collect()
        };
        let (a, b) = (host_with_bindings(), host_with_bindings());
        let first = seq(&a);
        assert_eq!(first, seq(&b), "two fresh VMs draw the same sequence");
        assert!(first.iter().take(8).all(|n| (1..=1000).contains(n)), "{first:?}");

        a.set_rng_seed(7);
        let seven = seq(&a);
        assert_ne!(seven, first, "a different seed gives a different sequence");
        a.set_rng_seed(7);
        assert_eq!(seq(&a), seven, "re-seeding replays the sequence");

        let x: f64 = a.eval("return math.random()").unwrap();
        assert!((0.0..1.0).contains(&x), "math.random() is in [0,1): {x}");
        let f: (f64, f64, f64) = a.eval("return math.randf(), math.randf(5), math.randf(2, 3)").unwrap();
        assert!((0.0..1.0).contains(&f.0) && (0.0..5.0).contains(&f.1) && (2.0..3.0).contains(&f.2), "math.randf, which dangerousbuilding calls: {f:?}");
        let err = a.exec("math.random(0)", "@empty").unwrap_err().to_string();
        assert!(err.contains("interval is empty"), "{err}");
    }

    #[test]
    fn compat_prelude_bridges_5_1_constructs() {
        let h = ScriptHost::bare().unwrap();
        let (a, b): (i64, i64) = h.eval("return unpack({10, 20})").unwrap();
        assert_eq!((a, b), (10, 20));
        let n: i64 = h.eval("return table.getn({1,2,3,4})").unwrap();
        assert_eq!(n, 4);
        // loadstring alias present
        let ok: bool = h.eval("return loadstring ~= nil").unwrap();
        assert!(ok);
    }

    #[test]
    fn module_system_import_and_inherit() {
        // Build a tiny two-module corpus in a temp dir.
        let dir = std::env::temp_dir().join(format!("m2script_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(
            dir.join("basething.lua"),
            "function Greet() return \"base\" end\nfunction Kind() return \"BASE\" end\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("childthing.lua"),
            "inherit(\"BaseThing\")\nfunction Kind() return \"CHILD\" end\n",
        )
        .unwrap();

        let h = ScriptHost::new(vec![dir.clone()]).unwrap();
        let child = h.load_module("ChildThing").unwrap();
        // own method
        let kind: String = child.get::<mercs2_luac::rt::Function>("Kind").unwrap().call(()).unwrap();
        assert_eq!(kind, "CHILD");
        // inherited method (via __index chain to BaseThing)
        let greet: String = child.get::<mercs2_luac::rt::Function>("Greet").unwrap().call(()).unwrap();
        assert_eq!(greet, "base");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `0x5D3220` reads a handle as the key of the `Name` hash index, the same probe a name's hash
    /// makes, so a handle resolves only if its value is a registered name hash; it is neither an
    /// error nor an identity. Anything neither reader takes pushes nil.
    #[test]
    fn get_guid_by_name_probes_the_name_index_with_a_handle() {
        const KEY: u64 = 0x8000_9AD2;
        let name_hash = mercs2_formats::hash::pandemic_hash_m2("Support Vehicle (Mig27)");

        let host = Rc::new(RefCell::new(RecordingHost::default()));
        host.borrow().guids.borrow_mut().register_name(name_hash, KEY as u32);
        let h = ScriptHost::bare().unwrap();
        h.register_engine(host.clone()).unwrap();

        let name_hash_handle = h.lua.create_function(move |_, ()| Ok(Guid(u64::from(name_hash)))).unwrap();
        let key_handle = h.lua.create_function(|_, ()| Ok(Guid(KEY))).unwrap();
        h.lua.globals().set("NameHashHandle", name_hash_handle).unwrap();
        h.lua.globals().set("KeyHandle", key_handle).unwrap();

        // The value is a registered name hash: the probe finds its owner.
        let found: Guid = h.eval("return Pg.GetGuidByName(NameHashHandle())").unwrap();
        assert_eq!(found, Guid(KEY));

        // The shipped case: a template's own key is not a name hash, so the probe misses.
        let missed: bool = h.eval("return Pg.GetGuidByName(KeyHandle()) == nil").unwrap();
        assert!(missed, "a handle no name hashes to must push nil, not itself");

        for arg in ["", "nil", "true", "false", "{}", "print"] {
            let src = format!("return Pg.GetGuidByName({arg}) == nil");
            let is_nil: bool = h.eval(&src).unwrap_or_else(|e| panic!("{src}: {e}"));
            assert!(is_nil, "{src}");
        }
        let empty: bool = h.eval("return Pg.GetGuidByName('') == nil").unwrap();
        assert!(empty, "\"\" hashes to 0, which fails the string read");

        // Retail keys a full userdata by its payload address, which this host has no equivalent of.
        let err = h.eval::<bool>("return Pg.GetGuidByName(newproxy()) == nil").unwrap_err();
        assert!(err.to_string().contains("full-userdata"), "{err}");
    }

    /// `0x5D7630`: with no number after the label (`0x59F780` fails, `0x5D76EE`/`0x5D76F0`) the range stored is `[0xB92874]`
    /// = 2.0 (`0x5D76F6`..`0x5D76FE`), passed to `0x4B2C60`; a number given is stored as it is. READ, not run against the exe.
    #[test]
    fn add_context_action_defaults_the_range_to_two() {
        let host = Rc::new(RefCell::new(RecordingHost::default()));
        let h = ScriptHost::bare().unwrap();
        h.register_engine(host.clone()).unwrap();
        let ranges = |h: &ScriptHost| -> Vec<(u64, f32)> {
            bindings::context_action::shared(&h.lua).borrow().records().iter().map(|r| (r.object, r.range)).collect()
        };
        let g = |k: u64| Guid(0x8000_0000 + k);
        h.lua.globals().set("G1", g(1)).unwrap();
        h.lua.globals().set("G2", g(2)).unwrap();
        h.lua.globals().set("G3", g(3)).unwrap();
        let ok: bool = h.eval("return Pg.AddContextAction(G1, 'a') == true and Pg.AddContextAction(G2, 'b', 5) == true and Pg.AddContextAction(G3, 'c', false) == true").unwrap();
        assert!(ok);
        assert_eq!(ranges(&h), vec![(g(1).0, 2.0), (g(2).0, 5.0), (g(3).0, 2.0)]);
    }

    /// `ObjectState.StartEmitter(guid, node, effect)` (`0x5D2FA0`) calls `0x4D28C0(guid, node, effect)` and
    /// `StopEmitter(guid, node, effect)` (`0x5D3090`) calls `0x4D2AF0(guid, effect)`, the node read and dropped; both are
    /// the three handles `fueltank.lua` passes. The `(guid, name)` form keeps its own call. A call whose node or effect is no
    /// handle reaches nothing.
    #[test]
    fn the_emitter_bindings_pass_their_handles_to_the_host() {
        let host = Rc::new(RefCell::new(RecordingHost::default()));
        let h = ScriptHost::bare().unwrap();
        h.register_engine(host.clone()).unwrap();
        h.exec(
            r#"
            local g = Pg.Spawn("PmcHqInterior", 0, 0, 0, 0, false, true)
            ObjectState.StartEmitter(g, ObjectState.GetStringHash("hp_flame"), ObjectState.GetStringHash("fx_fire"))
            ObjectState.StopEmitter(g, ObjectState.GetStringHash("hp_flame"), ObjectState.GetStringHash("fx_fire"))
            ObjectState.StartEmitter(g, "smoke")
            ObjectState.StartEmitter(g, "hp_flame", ObjectState.GetStringHash("fx_fire"))
            ObjectState.StopEmitter(g, ObjectState.GetStringHash("hp_flame"))
            "#,
            "@emitters",
        )
        .unwrap();
        let hash = mercs2_formats::hash::pandemic_hash_m2;
        let calls = host.borrow().emitters.clone();
        let g = calls[0].1;
        assert_eq!(
            calls,
            vec![
                ("start", g, vec![hash("hp_flame"), hash("fx_fire")]),
                ("stop", g, vec![hash("fx_fire")]),
                ("start_name", g, vec![5]),
            ]
        );
    }

    #[test]
    fn authentic_spawnactor_recipe_routes_to_host() {
        let host = Rc::new(RefCell::new(RecordingHost::default()));
        let h = ScriptHost::bare().unwrap();
        h.register_engine(host.clone()).unwrap();

        // Debug.Printf -> host.log ; Sys.GetLevelName -> host
        let lvl: String = h
            .eval("Debug.Printf(\"gui loaded\"); return Sys.GetLevelName()")
            .unwrap();
        assert_eq!(lvl, "vz");

        // Pg.GetGuidByName returns nil for an unspawned name → the game's `if not uGuid` is authentic.
        let is_nil: bool = h.eval("return Pg.GetGuidByName(\"Nope\") == nil").unwrap();
        assert!(is_nil);

        // Run the EXACT MrxUtil.SpawnActor body for the inanimate HqInterior against the real
        // Pg.Spawn / Object.* bindings (mrxutil.lua:463-490).
        // The spawned handle comes back as a `Guid` (lightuserdata), not an integer — see
        // [`crate::guid`]. Reading it as `i64` here is what a shipped script would do only if it did
        // arithmetic on a handle, which none of them does.
        let guid: Guid = h
            .eval(
                r#"
                local uGuid = Pg.GetGuidByName("HqInterior")
                if not uGuid then uGuid = Pg.Spawn("PmcHqInterior", 0, 0, 0, 0, false, true) end
                Object.SetName(uGuid, "HqInterior")
                Object.SetPosition(uGuid, 3750, 450, -3840)
                Object.SetYaw(uGuid, 0)
                return uGuid
                "#,
            )
            .unwrap();
        assert_eq!(guid, Guid(1));

        let hb = host.borrow();
        assert_eq!(hb.logs, vec!["gui loaded".to_string()]);
        assert_eq!(
            hb.spawns,
            vec![SpawnArgs {
                template: SpawnTemplate::Name("PmcHqInterior".to_string()),
                pos: [0.0, 0.0, 0.0],
                yaw: 0.0,
                remove_alpha_animation: false,
                net: true,
                collision_source: 0,
            }]
        );
        assert_eq!(hb.names, vec![(1u64, "HqInterior".to_string())]);
        assert_eq!(hb.positions, vec![(1u64, [3750.0, 450.0, -3840.0])]);
        assert_eq!(hb.yaws, vec![(1u64, 0.0)]);
    }

    /// The **coverage gate**. Installs the whole binding surface, writes the machine-readable
    /// `binding_coverage.json` next to the crate, and asserts the current baseline so later
    /// progress (or a regression) is visible as a diff. `remaining` = required cfuncs still lacking a
    /// real body — the "N stubs remaining" metric, which must only ever go **down**.
    ///
    /// When you fill a namespace, re-run this test to regenerate the JSON, then bump the
    /// asserted `EXPECTED_REAL` / `EXPECTED_REMAINING` below (they should move in opposite directions).
    #[test]
    fn coverage_report() {
        // Baseline of the current build. Update as namespaces land bodies (the Lua-hook TDD pass added the
        // Event system + Player economy/getters + Object health/labels + Sys game-state handshake).
        // +1 namespace / +2 required / +2 real: the `Table` engine global (`Table.Create`,
        // `Table.InsertI`). Not in the Surface-B trace — recovered from its only call sites, in
        // `MrxGuiBase:Widget:GetChildren`. Without it that returns nil and every `pairs(GetChildren())`
        // in the GUI layer throws, which takes down any boot that imports MrxUtil (see table_ext.rs).
        // 36 → 37 and 1088 → 1092 on 2026-07-26: the `Movie` table (registry row 21, VA 0x00B99BBC,
        // 4 cfuncs) was missing from this crate entirely, so the harness had been under-counting the
        // engine surface by one namespace and four bindings. Its four are `stub`, and deliberately
        // NOT counted as real — retail has real bodies there; we simply have no movie playback yet.
        // 37 → 39 and 1092 → 1094: the `Disguise` and `FactionZone` tables (registry rows 28 and 29,
        // VAs 0x00B98F94 and 0x00B98FA4, one `Init` each) were missing from this crate, and row 22's
        // table was installed as `Face` where the registry and the scripts name it `Animation`.
        // 39 → 41 and 1094 → 1097: `Graphics.Contrast` (2 cfuncs, rows at 0x00B9A710) and
        // `Graphics.Monochrome` (1 cfunc, row at 0x00B9A730), sub-tables of the `Graphics` luaL_Reg
        // that this crate did not install; `SetDefaultAtmosphere` calls all three.
        const EXPECTED_NAMESPACES: usize = 41;
        const EXPECTED_REQUIRED: usize = 1097;
        // Binding-surface burn-down. ALL 1094 Required cfuncs are installed & callable
        // (tests/binding_smoke.rs enforces that). The split is the HONEST progress metric:
        //   real  = BACKED — wired to a real engine mechanism (`mercs2_ai`/`faction`/`population`/
        //           `audio`/…) or reads real host state. A wrong body here is a bug.
        //   stub  = UNBACKED — a deliberate no-op because the engine system behind it isn't built yet
        //           (HUD renderer, DSP, exclusion zones, …) OR the retail cfunc is genuinely stripped.
        //           These are the burn-down: docs/modernization/binding_burndown.md tracks each by the
        //           system it needs. `stub` is NOT "done" — it's "not built yet".
        // De-stub work moves a name real←stub. Session start: real 86 / stub 9. Ai vertical wired its
        // order ring + faction mood + spawner tweaks (real +31); Vehicle vertical wired the hijack FSM
        // + turret aim + RestoreHealth (real +13); Sound vertical wired category pitch + the bank
        // load/unload/ambience residency family (real +12); Sys vertical wired the engine-config store
        // (time scale / level+master-script / tutorials / autosave / save-version / viewports; real +10);
        // ObjectFilter vertical wired the label-expr query registry + object label store (real +7);
        // Object Attach/Detach wired the real attachment graph (real +2); VO wired cancel/pause/
        // cinematic-mode to the real VoManager (real +7); HUD wired the retained-mode widget tree
        // (mercs2_ui::WidgetTree) — widget/image/text/sprite/movie/flash/minimap create+mutate+query
        // (real +55); Gui wired the world-marker set (mercs2_ui::MarkerSet) + texture/font handles
        // (real +16); render-state vertical wired Atmosphere (generic value/color/int store + time) +
        // Bloom + Graphics + Fade to mercs2_core::RenderSettings (real +40); CameraFx wired the cinematic
        // camera controller pose/shake/blend/follow (real +13); Inventory wired the per-character
        // weapon loadout (set/get/equip/drop/destroy) (real +4); Weapon ammo + Fire burning state +
        // object health/SendDamage wired to real host state (real +7); Pg regions/alarms + Airstrike
        // designator lifecycle + recorded ordnance spawns wired to real host state (real +13); Human
        // weapon/ragdoll/grapple/carry/jostle flag verbs wired to a per-human flag store (real +13);
        // Net session mode (IsServer/IsClient/IsActive/IsLobby/GetHostName + Start/Connect/Lobby/Stop)
        // wired to a real NetState (real +6); ObjectState SetState/emitters + Face bind/play + Report
        // faction-report lifecycle wired to real host state (real +12); Player mode gates
        // (input/cinematic/survival/grapple/scope/vehicle-lock/disguise/PDA/satellite + scalars) wired
        // to a real player-mode store (real +18); seat occupancy (Enter/Transfer/ForceExit) +
        // Vehicle.RestoreAmmo wired to real host state (real +4); Sound dynamic-music/DSP command log +
        // Net SendEvent_* mission-event log wired as real recorded intents (real +120); the entire
        // action residue (Hud/Object/Lti/Pg/Camera/Sys/Gui/Ai/Atmosphere/Vo/ObjectFilter/ObjectState
        // animation/menu/spawner/param/marker-category verbs) → recorded command logs (real +231).
        // Remaining unbacked = genuine dev stubs (debug menu, asset dumps) + a few getters/subsystem gaps.
        //
        // The Player rewrite (2026-07-26) reworked all 107 `Player` bodies against `player_code_map.md` and moved
        // three verbs off the recorded-command log onto retained-callback registries — `Player`'s eight
        // callback registrations, plus `Hud.SetMovieEndCallback` and `Hud.InterpolateWidget`. **The
        // counts below do not move**: `record_all` already counted as `real`, and that was the problem.
        // `stringify_arg` maps `Value::Function` → `""`, so every one of those closures was destroyed at
        // registration and pushed into a Vec nothing drains. Since `MrxGuiBase`'s animation queue chains
        // itself through `InterpolateWidget`'s completion callback, that single sink was holding up the
        // entire GUI — every fade and menu transition, the intro cinematic, and with it the release of
        // `STATE_WAITFORGAME`. Real/stub totals were never the signal here; whether a callback can fire
        // is. ~205 verbs still route to `script_cmds` with no drain — that remains open.
        // 1060 → 1059: `Atmosphere.SetSky` is a stub, the shared `return 0` no-op in every retail build.
        // 1059 → 1064: `_SYS._IMPORT`, `_INHERIT`, `_DYNAMIC_IMPORT`, `_DYNAMIC_REMOVE` and
        // `_MODULEINDEX` are the loader's.
        // 1064 → 1067: `Graphics.Contrast.{SetLimit,SetMultiplier}` and
        // `Graphics.Monochrome.SetGradient`.
        // 1067 → 1068: `Object.SetTransformToObject` (`0x005CD1F0`), a stub until its hardpoint and target transform landed.
        const EXPECTED_REAL: usize = 1068;
        // 28 → 32 on 2026-07-26 with the `Movie` namespace. Note these four are the one place in this
        // crate where `stub` does NOT mean "retail also does nothing": `Movie.{Start,Stop,Pause,Resume}`
        // have real retail bodies (`0x005C6510`/`0x005C6480`/`0x005C64B0`/`0x005C64E0`, none of them the
        // shared `0x006D5640` no-op). They are unimplemented here pending a movie/Bink path, and are
        // counted as debt rather than as faithful no-ops.
        // 32 → 34 with `Disguise.Init` and `FactionZone.Init`: retail bodies (`0x005E0B50`,
        // `0x005E0C80`) that take a callback no system here calls yet. Debt, as the `Movie` four are.
        // 34 → 35 with `Atmosphere.SetSky`, which retail also does nothing for.
        // 35 → 30: five `_SYS` hooks are real.
        // 30 → 29: `Object.SetTransformToObject` is real (see EXPECTED_REAL).
        const EXPECTED_STUB: usize = 29;

        let host = Rc::new(RefCell::new(RecordingHost::default()));
        let h = ScriptHost::bare().unwrap();
        let cov = h.register_engine_reported(host).unwrap();

        let t = totals(&cov);
        assert_eq!(t.namespaces, EXPECTED_NAMESPACES, "namespace count changed");
        assert_eq!(
            t.required, EXPECTED_REQUIRED,
            "required cfunc surface changed — did the seed move?"
        );
        assert_eq!(
            t.real, EXPECTED_REAL,
            "real-body count regressed/changed — bump EXPECTED_REAL when a system lands bodies"
        );
        assert_eq!(t.stub, EXPECTED_STUB, "stub count changed");
        assert_eq!(
            t.remaining,
            EXPECTED_REQUIRED - EXPECTED_REAL,
            "'stubs remaining' must equal required-real"
        );

        // Spot-check the boot-slice namespaces route correctly.
        let by = |name: &str| cov.iter().find(|c| c.namespace == name).unwrap();
        assert_eq!(by("Debug").real_count(), 1);
        assert_eq!(by("Sys").real_count(), 64);
        assert_eq!(by("Pg").real_count(), 80);
        assert_eq!(by("Object").real_count(), 87);
        assert_eq!(by("Object").stub_count(), 0);
        assert_eq!(by("Player").real_count(), 107);
        assert_eq!(by("Event").real_count(), 4);
        assert_eq!(by("Vehicle").real_count(), 40);
        assert_eq!(by("Sound").real_count(), 88);
        // Pg.Spawn/GetGuidByName really live in table 0x00b99328 (the trace corrects the doc label).
        assert_eq!(by("Pg").table_va, 0x00B99328);

        // Emit the machine-readable report for CI / later systems to watch trend to zero.
        let json = coverage_json(&cov);
        let out =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("binding_coverage.json");
        std::fs::write(&out, &json).expect("write binding_coverage.json");
        assert!(json.contains("\"remaining\""));

        // Drift alarm: `NAMESPACES` (the offline-enumerable metadata table used by tooling like
        // the EmmyLua stubs generator) MUST agree with `install_all`'s output. When a namespace is
        // added under `bindings/`, BOTH `install_all`'s inner macro AND `NAMESPACES` must be
        // updated — this pins the two together so silent drift is a hard test failure.
        assert_eq!(
            cov.len(),
            NAMESPACES.len(),
            "install_all wires {} namespaces but NAMESPACES lists {} — one was updated, the other \
             was not",
            cov.len(),
            NAMESPACES.len()
        );
        for (c, m) in cov.iter().zip(NAMESPACES.iter()) {
            assert_eq!(
                c.namespace, m.namespace,
                "order mismatch between install_all and NAMESPACES"
            );
            assert_eq!(c.global, m.global, "{}: global drift", c.namespace);
            assert_eq!(c.table_va, m.table_va, "{}: table_va drift", c.namespace);
            // Compare the REQUIRED arrays by value, not by slice-pointer: the compiler may
            // materialize distinct copies of the same `pub const REQUIRED: &[Required]` across
            // translation units, so pointer equality is not guaranteed even when the data is.
            assert_eq!(
                c.required.len(),
                m.required.len(),
                "{}: REQUIRED length drift ({} vs {})",
                c.namespace,
                c.required.len(),
                m.required.len()
            );
            for (a, b) in c.required.iter().zip(m.required.iter()) {
                assert_eq!(
                    a.name, b.name,
                    "{}: REQUIRED name drift",
                    c.namespace
                );
                assert_eq!(
                    a.corpus_calls, b.corpus_calls,
                    "{} {}: corpus_calls drift",
                    c.namespace, a.name
                );
            }
        }
    }

    // ---------------------------------------------------------------------------
    // `attribution` — the seam-hardening step 3 pcall wrapper. Lives here (not next to
    // `attribution.rs`) because `RecordingHost` covers the 200+-method `EngineHost` surface
    // this needs and there is no in-crate host that would satisfy the trait with less.
    // ---------------------------------------------------------------------------

    /// A `Function` in a live Lua state that throws when called — the raw material every
    /// attribution test needs. Kept local because building it in-line at each test would be
    /// three lines each; extracting makes the tests read like assertions.
    fn erroring_fn(h: &ScriptHost, body: &str) -> mercs2_luac::rt::Function {
        h.eval::<mercs2_luac::rt::Function>(&format!(
            "return function() {body} end"
        ))
        .expect("compile")
    }

    #[test]
    fn attribution_a_thrown_callback_emits_mod_crash_and_propagates() {
        // `RecordingHost::log` discards the source string and keeps only the message; since the
        // default `log_mod_crash` prefixes every emitted line with `[mod-crash]`, filtering the
        // stored messages by that prefix reproduces the same signal. The attribution TL slot
        // is populated by `register_engine`, so nothing here has to set it up explicitly.
        let host = Rc::new(RefCell::new(RecordingHost::default()));
        let h = ScriptHost::bare().unwrap();
        h.register_engine(host.clone()).unwrap();
        let f = erroring_fn(&h, "error('kaboom')");

        let result: mercs2_luac::rt::Result<()> =
            crate::attribution::call_attributed(&f, (), "Event.TimerRelative");
        assert!(result.is_err(), "error must propagate after logging");
        let host_borrow = host.borrow();
        let crashes: Vec<&String> = host_borrow
            .logs
            .iter()
            .filter(|m| m.starts_with("[mod-crash]"))
            .collect();
        assert_eq!(crashes.len(), 1, "one crash line per throw: {crashes:?}");
        assert!(
            crashes[0].starts_with("[mod-crash] Event.TimerRelative:"),
            "site must be named: {}",
            crashes[0]
        );
        assert!(
            crashes[0].contains("kaboom"),
            "raised error must round-trip: {}",
            crashes[0]
        );
    }

    /// A source holding `scripts` (name, Lua source), each compiled to bytecode with its DEPS.
    fn bytecode_source(scripts: &[(&str, &str)]) -> impl Fn(u32) -> Result<Option<ScriptResource>, String> + 'static {
        let held: HashMap<u32, ScriptResource> = scripts
            .iter()
            .map(|(name, src)| {
                let mut r = ScriptResource::from_source(name, src).unwrap();
                r.chunk = mercs2_luac::compile(src, &format!("@{name}")).unwrap();
                (pandemic_hash_m2(name), r)
            })
            .collect();
        move |hash| Ok(held.get(&hash).cloned())
    }

    /// A fetched chunk may be bytecode: it runs in its own env, `inherit` adds a fetched base to the
    /// env's inherit list, and `Init(env)` runs once the module's DEPS let it — the same as a `.lua`
    /// file.
    #[test]
    fn module_source_runs_fetched_bytecode() {
        let h = ScriptHost::with_module_source(bytecode_source(&[
            ("Base", "function Greet() return 'hi' end"),
            ("Child", "inherit('Base')\nfunction Init(self) nInit = 7; bSelf = self == _THIS end"),
        ]))
        .unwrap();
        let m = h.load_module("Child").unwrap();
        assert_eq!(m.get::<i64>("nInit").unwrap(), 7);
        assert!(m.get::<bool>("bSelf").unwrap(), "Init is called with the module's env (`0x5A0DB0`)");
        let greet: mercs2_luac::rt::Function = m.get("Greet").unwrap();
        assert_eq!(greet.call::<String>(()).unwrap(), "hi");
    }

    /// `import` only binds (`_SYS._IMPORT`, `0x5AE2D0`): it runs nothing, returns nothing, binds the
    /// env of a module whose env was built and nil for one never queued; a name with no script
    /// resource is an error (retail crashes reading `[NULL+0x40]`, `0x5AE372`).
    #[test]
    fn import_binds_and_never_runs_a_module() {
        let h = ScriptHost::with_module_source(bytecode_source(&[("Quiet", "nRan = 1")])).unwrap();
        let (returned, bound): (bool, bool) = h.eval("local r = import('Quiet') return r == nil, Quiet == nil").unwrap();
        assert!(returned && bound, "a never-queued module binds nil and import returns nothing");
        assert_eq!(h.script_state("Quiet"), 1, "importing it queued nothing");
        let m = h.load_module("Quiet").unwrap();
        let same: bool = h.eval("import('Quiet') return Quiet == _MODULES.quiet and Quiet.nRan == 1").unwrap();
        assert!(same, "once its env is built, import binds it: {m:?}");
        let e = h.exec("import('Nowhere')", "@t").unwrap_err().to_string();
        assert!(e.contains("no script resource"), "{e}");
    }

    /// A module's own `import` binds the env its DEPS made: the importer's body reads the imported
    /// module's table (its body ran first: it is a DEPS child).
    #[test]
    fn a_body_reads_the_module_it_imports() {
        let h = ScriptHost::with_module_source(bytecode_source(&[
            ("Dep", "function Get() return 41 end"),
            ("User", "import('Dep')\nnGot = Dep.Get() + 1"),
        ]))
        .unwrap();
        let m = h.load_module("User").unwrap();
        assert_eq!(m.get::<i64>("nGot").unwrap(), 42);
    }

    /// `_SYS._IMPORT(env, name)` binds into the caller's env (`rawset(env, name, module)`), not the
    /// globals, and a module's read of a name only another module imported finds nothing:
    /// `_MODULEINDEX` ends in a raw read of the globals (`0x5AEC9A`), which the auto-stub layer on
    /// the globals' metatable does not answer.
    #[test]
    fn import_binds_into_the_importer_and_the_globals_are_read_raw() {
        let h = ScriptHost::with_module_source(bytecode_source(&[
            ("Dep", "function Get() return 41 end"),
            ("User", "import('Dep')"),
            ("Other", "function Look() return Dep, Missing end"),
        ]))
        .unwrap();
        h.enable_autostub(Rc::new(RefCell::new(std::collections::BTreeSet::new()))).unwrap();
        let user = h.load_module("User").unwrap();
        let other = h.load_module("Other").unwrap();
        let dep = h.eval::<Table>("return _MODULES.dep").unwrap();
        assert_eq!(user.raw_get::<Table>("Dep").unwrap(), dep);
        assert!(h.eval::<bool>("return rawget(_G, 'Dep') == nil").unwrap(), "no global binding");
        let look: mercs2_luac::rt::Function = other.get("Look").unwrap();
        let (a, b): (Value, Value) = look.call(()).unwrap();
        assert!(matches!((a, b), (Value::Nil, Value::Nil)), "Other never imported Dep; the stub layer does not answer a raw read");
    }

    /// A module no source holds is an error naming it.
    #[test]
    fn module_source_reports_a_missing_module() {
        let h = ScriptHost::with_module_source(|_| Ok(None)).unwrap();
        let e = h.load_module("Nowhere").unwrap_err().to_string();
        assert!(e.contains("is in no mounted archive"), "{e}");
    }

    /// The module a test's `dynamic_import`s come from: `_SYS._DYNAMIC_IMPORT` takes its importer
    /// from the calling function's env (`[1]`), so a request is made from a module function, as the
    /// shipped scripts make it (not a tail call: `_SYS._GETFENV(2)` raises for one).
    const ASKER: (&str, &str) = ("Asker", "function Ask(s, f, t) local b = dynamic_import(s, f, t) return b end");

    /// A host whose source holds `Late` (a module that sets `nLoaded`) and [`ASKER`], loaded.
    fn late_host() -> ScriptHost {
        let h = ScriptHost::with_module_source(bytecode_source(&[("Late", "nLoaded = 1"), ASKER])).unwrap();
        h.load_module("Asker").unwrap();
        h
    }

    /// An ObjectScript's life (`0x66C1F0`, `0x66C280`, `0x66C2D0`, `0x66C350`): two users each take a reference at
    /// begin, the poll waits for state 5 (so `Init` ran, once), `OnActivate(guid, owner|nil, (float)Param, env)` is
    /// called with the env as the hidden fourth argument, an undefined callback and a script no archive holds do
    /// nothing, and `Deinit` runs at the last release only.
    #[test]
    fn an_object_script_is_requested_polled_called_and_released() {
        use mercs2_luac::rt::Value;
        let scripts = [
            (
                "Obj",
                "function Init() nInit = (nInit or 0) + 1 end\nfunction Deinit() nDeinit = (nDeinit or 0) + 1 end\n\
                 function OnActivate(g, o, f, env) tAct = tAct or {} tAct[#tAct + 1] = {type(g), o == nil, f, env == _THIS} end\n\
                 function OnDeactivate(g, o, f, env) nDeact = (nDeact or 0) + 1 end",
            ),
            ("Holder", ""),
        ];
        let h = ScriptHost::with_module_source(bytecode_source(&scripts)).unwrap();
        let rows: Vec<(u32, ScriptBlock, Vec<u32>)> =
            scripts.iter().map(|(n, src)| (pandemic_hash_m2(n), (0, 1), ScriptResource::from_source(n, src).unwrap().deps)).collect();
        let deps = rows.clone();
        h.set_script_blocks(ScriptBlocks::new(
            rows.iter().map(|(h, b, _)| (*h, *b)),
            Box::new(move |block| Ok(deps.iter().filter(|(_, b, _)| *b == block).map(|(h, _, d)| (*h, d.clone())).collect())),
        ))
        .unwrap();
        h.add_script_ref("Holder").unwrap();
        let refs = h.script_refs_handle();
        let obj = pandemic_hash_m2("Obj");
        assert!(!refs.request(pandemic_hash_m2("Nowhere")).unwrap(), "a script no archive holds cancels the activation");
        assert!(refs.request(obj).unwrap() && refs.request(obj).unwrap());
        assert_eq!(h.script_refs("Obj"), 2);
        assert!(!refs.ready(obj).unwrap(), "the first poll queues it");
        let guid = crate::Guid(0x4000_0001);
        let args = |h: &ScriptHost| {
            use mercs2_luac::rt::IntoLua;
            vec![guid.into_lua(h.lua()).unwrap(), Value::Nil, Value::Number(7.0)]
        };
        assert!(!h.call_object_script(obj, "OnActivate", args(&h)).unwrap(), "a script not past state 3 is not called");
        h.pump_scripts().unwrap();
        assert!(refs.ready(obj).unwrap(), "state 5 after the pump");
        assert_eq!(h.eval::<i64>("return _MODULES.obj.nInit").unwrap(), 1, "Init ran once for two users");
        assert!(h.call_object_script(obj, "OnActivate", args(&h)).unwrap());
        assert!(!h.call_object_script(obj, "OnNothing", args(&h)).unwrap(), "an undefined callback is skipped");
        let seen: (String, bool, f64, bool) = h.eval("local t = _MODULES.obj.tAct[1] return t[1], t[2], t[3], t[4]").unwrap();
        assert_eq!(seen, ("userdata".to_string(), true, 7.0, true));
        assert!(h.call_object_script(obj, "OnDeactivate", args(&h)).unwrap());
        h.release_object_script(obj).unwrap();
        assert_eq!(h.eval::<Option<i64>>("return _MODULES.obj.nDeinit").unwrap(), None, "a user is left");
        h.release_object_script(obj).unwrap();
        assert_eq!(h.eval::<i64>("return _MODULES.obj.nDeinit").unwrap(), 1, "Deinit at the last release");
    }

    /// `0x59C6B0` -> `0x649CC0`: an object script released before the poll reached state 5 is no error. At
    /// state 1 (never read) nothing runs and the count reaches 0; at state 2 or past `Deinit` is read from
    /// the env, yet the flag and the fall to state 3 are only from state 5.
    #[test]
    fn an_object_script_released_before_it_is_ready_reaches_no_reference() {
        let scripts = [("Obj", "function Init() nInit = (nInit or 0) + 1 end\nfunction Deinit() nDeinit = (nDeinit or 0) + 1 end"), ("Holder", "")];
        let h = ScriptHost::with_module_source(bytecode_source(&scripts)).unwrap();
        let rows: Vec<(u32, ScriptBlock, Vec<u32>)> =
            scripts.iter().map(|(n, src)| (pandemic_hash_m2(n), (0, 1), ScriptResource::from_source(n, src).unwrap().deps)).collect();
        let deps = rows.clone();
        h.set_script_blocks(ScriptBlocks::new(
            rows.iter().map(|(h, b, _)| (*h, *b)),
            Box::new(move |block| Ok(deps.iter().filter(|(_, b, _)| *b == block).map(|(h, _, d)| (*h, d.clone())).collect())),
        ))
        .unwrap();
        h.add_script_ref("Holder").unwrap();
        let refs = h.script_refs_handle();
        let obj = pandemic_hash_m2("Obj");
        assert!(refs.request(obj).unwrap());
        assert!(!refs.ready(obj).unwrap(), "queued, not ready");
        h.release_object_script(obj).unwrap();
        assert_eq!(h.script_refs("Obj"), 0, "the count reached 0 with no error");
        assert!(!h.script_released("Obj"), "no flag below state 5");
    }

    /// `dynamic_remove` releases the reference its `dynamic_import` added (x360 `0x82306198`). At no
    /// reference left the module's `Deinit` runs and it sits at state 3 (`0x649CC0`); a later
    /// `dynamic_import` queues it again and only its `Init` runs, in the env that kept its globals.
    /// When no script of its block holds a reference, the block's scripts are destroyed: the env leaves
    /// `_MODULES`, each DEPS child is released, and the next load runs the body in a fresh env.
    #[test]
    fn dynamic_remove_deinits_at_no_reference_and_destroys_an_unheld_block() {
        let scripts = [
            ("Asker", "function Ask(s, f) local b = dynamic_import(s, f) return b end\nfunction Remove(s) dynamic_remove(s) end"),
            ("Holder", ""),
            ("Solo", "_G.nSoloBodies = (_G.nSoloBodies or 0) + 1\nfunction Init() nInit = (nInit or 0) + 1 end\nfunction Deinit() nDeinit = (nDeinit or 0) + 1 end"),
            ("Child", "function Init() nInit = (nInit or 0) + 1 end\nfunction Deinit() nDeinit = (nDeinit or 0) + 1 end"),
            ("Layout", "import('Child')\n_G.nLayoutBodies = (_G.nLayoutBodies or 0) + 1\nfunction Deinit() _G.nLayoutDeinits = (_G.nLayoutDeinits or 0) + 1 end"),
        ];
        let h = ScriptHost::with_module_source(bytecode_source(&scripts)).unwrap();
        let held = (0, 1);
        let demand = (0, 2);
        let block_of = |n: &str| if n == "Layout" { demand } else { held };
        let rows: Vec<(u32, ScriptBlock, Vec<u32>)> =
            scripts.iter().map(|(n, src)| (pandemic_hash_m2(n), block_of(n), ScriptResource::from_source(n, src).unwrap().deps)).collect();
        let deps = rows.clone();
        h.set_script_blocks(ScriptBlocks::new(
            rows.iter().map(|(h, b, _)| (*h, *b)),
            Box::new(move |block| Ok(deps.iter().filter(|(_, b, _)| *b == block).map(|(h, _, d)| (*h, d.clone())).collect())),
        ))
        .unwrap();
        h.add_script_ref("Holder").unwrap();
        h.load_module("Asker").unwrap();
        let pump = || {
            h.pump_scripts().unwrap();
            h.pump_scripts().unwrap();
        };

        h.exec("_MODULES.asker.Ask('Solo')", "@t").unwrap();
        pump();
        let solo = h.eval::<Table>("return _MODULES.solo").unwrap();
        assert_eq!((h.script_state("Solo"), h.script_refs("Solo")), (5, 1));
        assert!(h.eval::<bool>("return rawget(_MODULES.asker, 'Solo') == _MODULES.solo and rawget(_G, 'Solo') == nil").unwrap(), "the dispatcher binds into the importer's env");
        h.exec("_MODULES.asker.Remove('Nowhere') _MODULES.asker.Remove('Holder')", "@t").unwrap();
        assert_eq!(h.script_refs("Holder"), 1, "a remove with no edge releases nothing");
        h.exec("_MODULES.asker.Remove('Solo')", "@t").unwrap();
        assert_eq!((h.script_state("Solo"), h.script_refs("Solo"), h.script_released("Solo")), (3, 0, true));
        assert_eq!(solo.get::<i64>("nDeinit").unwrap(), 1);
        assert!(h.eval::<bool>("return rawget(_MODULES.asker, 'Solo') == nil").unwrap(), "the edge at 0 clears the importer's key (`0x8230BBF8`)");
        assert!(h.script_held("Solo"), "its block is held: not destroyed");
        h.exec("_MODULES.asker.Ask('Solo')", "@t").unwrap();
        pump();
        assert_eq!(h.script_state("Solo"), 5);
        let again = h.eval::<Table>("return _MODULES.solo").unwrap();
        assert_eq!(again, solo, "the env survived the Deinit");
        assert_eq!((solo.get::<i64>("nInit").unwrap(), h.eval::<i64>("return nSoloBodies").unwrap()), (2, 1), "Init again, the body once");

        h.exec("_MODULES.asker.Ask('Layout')", "@t").unwrap();
        pump();
        let layout = h.eval::<Table>("return _MODULES.layout").unwrap();
        assert_eq!((h.script_state("Layout"), h.script_state("Child"), h.script_refs("Child")), (5, 5, 1));
        h.exec("_MODULES.asker.Remove('Layout')", "@t").unwrap();
        assert_eq!(h.eval::<i64>("return nLayoutDeinits").unwrap(), 1);
        assert!(!h.script_held("Layout") && h.eval::<bool>("return _MODULES.layout == nil").unwrap(), "the layout's block holds no reference: destroyed");
        assert_eq!((h.script_state("Child"), h.script_refs("Child"), h.script_released("Child")), (3, 0, true), "its DEPS child released");
        h.exec("_MODULES.asker.Ask('Layout')", "@t").unwrap();
        pump();
        let fresh = h.eval::<Table>("return _MODULES.layout").unwrap();
        assert!(fresh != layout, "a fresh env");
        assert_eq!(h.eval::<i64>("return nLayoutBodies").unwrap(), 2, "the body ran again");
        let child = h.eval::<Table>("return _MODULES.child").unwrap();
        assert_eq!((h.script_state("Child"), child.get::<i64>("nInit").unwrap()), (5, 2), "the child's Init ran again under its parent's step");
    }

    /// A `dynamic_import` from an env that names no module is an error (retail dereferences the
    /// NULL importer, v1.1 AV `0x59C81A`).
    #[test]
    fn a_dynamic_import_from_no_module_is_an_error() {
        let h = late_host();
        let e = h.exec("dynamic_import('Late')", "@t").unwrap_err().to_string();
        assert!(e.contains("names no module"), "{e}");
    }

    /// `_SYS._DYNAMIC_IMPORT` (`0x005AE580`) only takes a slot: it answers `true` and runs neither the
    /// module nor the callback. The first dispatcher after it (`0x8230A838`) finds `Late` resident
    /// and not ready and queues it (`0x823063A0`); the next script update's walk runs it, and that
    /// update's dispatcher calls `fCallback(unpack(tData), mModule)`.
    #[test]
    fn dynamic_import_answers_once_a_walk_has_run_the_module() {
        let h = late_host();
        h.exec(
            "tGot = nil\nbQueued = _MODULES.asker.Ask('Late', function(a, b, m) tGot = {a, b, m.nLoaded} end, {'x', 'y'})",
            "@t",
        )
        .unwrap();
        assert!(h.eval::<bool>("return bQueued").unwrap(), "a free slot answers true");
        assert!(h.eval::<bool>("return tGot == nil").unwrap(), "the callback waits for the dispatcher");
        assert_eq!(h.dynamic_imports_pending(), 1);
        h.pump_scripts().unwrap();
        assert!(h.eval::<bool>("return tGot == nil").unwrap(), "the first dispatcher only queues the module");
        assert_eq!(h.script_state("Late"), 1);
        h.pump_scripts().unwrap();
        assert_eq!(h.eval::<(String, String, i64)>("return tGot[1], tGot[2], tGot[3]").unwrap(), ("x".into(), "y".into(), 1));
        assert_eq!(h.dynamic_imports_pending(), 0, "the slot is freed");
    }

    /// The table has 128 slots (`FUN_005A1ED0` scans `i < 0x80`): the 129th request is refused.
    #[test]
    fn the_129th_pending_dynamic_import_is_refused() {
        let h = late_host();
        h.exec("tAnswers = {}\nfor i = 1, 129 do tAnswers[i] = _MODULES.asker.Ask('Late') end", "@t").unwrap();
        assert!(h.eval::<bool>("return tAnswers[128]").unwrap());
        assert!(!h.eval::<bool>("return tAnswers[129]").unwrap(), "no slot left");
        assert_eq!(h.dynamic_imports_pending(), DYNAMIC_IMPORT_SLOTS);
        h.pump_scripts().unwrap();
        h.pump_scripts().unwrap();
        assert_eq!(h.dynamic_imports_pending(), 0);
    }

    /// A name no archive holds reaches the callback as `nil` at the first dispatcher (`0x8230A838`'s
    /// failure branch).
    #[test]
    fn a_dynamic_import_that_cannot_load_calls_back_with_nil() {
        let h = late_host();
        h.exec("bCalled = false\n_MODULES.asker.Ask('Nowhere', function(m) bCalled = true; mGot = m end)", "@t").unwrap();
        h.pump_scripts().unwrap();
        assert!(h.eval::<bool>("return bCalled and mGot == nil").unwrap());
    }

    /// The dispatcher reads each slot as it reaches it and frees a slot after its callback: a request
    /// the callback of slot 0 makes takes slot 1 or 2. `Late`, ready, is answered by the same loop;
    /// `Other`, resident and not ready, is queued by it, run by the next walk and answered then.
    #[test]
    fn a_request_made_by_a_callback_is_seen_by_the_same_loop_in_a_later_slot() {
        let h = ScriptHost::with_module_source(bytecode_source(&[("Late", "nLoaded = 1"), ("Other", "nOther = 2"), ASKER])).unwrap();
        h.load_module("Asker").unwrap();
        h.exec(
            "nSeen = 0\nlocal A = _MODULES.asker\nA.Ask('Late', function() A.Ask('Other', function() nSeen = nSeen + 1 end); A.Ask('Late', function() nSeen = nSeen + 10 end) end)",
            "@t",
        )
        .unwrap();
        h.pump_scripts().unwrap();
        assert_eq!(h.eval::<i64>("return nSeen").unwrap(), 0, "the first dispatcher queues Late");
        h.pump_scripts().unwrap();
        assert_eq!(h.eval::<i64>("return nSeen").unwrap(), 10, "the ready module answers in the same loop, the queued one does not");
        h.pump_scripts().unwrap();
        assert_eq!(h.eval::<i64>("return nSeen").unwrap(), 11);
    }

    #[test]
    fn attribution_a_clean_call_produces_no_crash_line() {
        let host = Rc::new(RefCell::new(RecordingHost::default()));
        let h = ScriptHost::bare().unwrap();
        h.register_engine(host.clone()).unwrap();
        let f = h
            .eval::<mercs2_luac::rt::Function>("return function() return 42 end")
            .unwrap();

        let v: i64 = crate::attribution::call_attributed(&f, (), "Test.Ok").unwrap();
        assert_eq!(v, 42);
        let any_crash = host
            .borrow()
            .logs
            .iter()
            .any(|m| m.starts_with("[mod-crash]"));
        assert!(!any_crash, "clean calls must not emit [mod-crash]");
    }

    #[test]
    fn attribution_method_form_is_equivalent_to_call_attributed() {
        use crate::attribution::LuaFnExt;
        let host = Rc::new(RefCell::new(RecordingHost::default()));
        let h = ScriptHost::bare().unwrap();
        h.register_engine(host.clone()).unwrap();
        let f = erroring_fn(&h, "error('boom')");

        let _: mercs2_luac::rt::Result<()> = f.call_attr((), "Test.Method");
        let crashes = host
            .borrow()
            .logs
            .iter()
            .filter(|m| m.starts_with("[mod-crash]"))
            .count();
        assert_eq!(crashes, 1, "method form must go through the same sink");
    }

    #[test]
    fn attribution_degrades_silently_when_no_host_is_registered() {
        // Without a `register_engine` call the TL slot is `None`; `call_attributed` still
        // returns the propagated error but drops the log line. That is exactly the shape a
        // test-only ScriptHost with no engine binding shows, and it MUST not panic.
        crate::attribution::clear_active_host();
        let h = ScriptHost::bare().unwrap();
        let f = erroring_fn(&h, "error('lonely')");

        let result: mercs2_luac::rt::Result<()> =
            crate::attribution::call_attributed(&f, (), "Test.NoHost");
        assert!(result.is_err(), "the error still propagates");
    }

    #[test]
    fn attribution_flows_through_a_real_event_scriptevent_dispatch() {
        // End-to-end proof that `bindings::event::fire_script_event` — one of the 12 sites
        // routed to `call_attr` — actually emits `[mod-crash]` when the mission-authored
        // callback throws. Without this, the routing edits could go stale silently.
        let host = Rc::new(RefCell::new(RecordingHost::default()));
        let h = ScriptHost::bare().unwrap();
        h.register_engine(host.clone()).unwrap();

        // A mission-style registration: `Event.Create(Event.ScriptEvent, {"mpPlayerLeft"},
        // bad_callback, {})` — the shape a real contract script uses. The callback throws.
        h.eval::<()>(
            "handle = Event.CreatePersistent(Event.ScriptEvent, {'boom'}, function() error('kaboom') end, {})",
        )
        .unwrap();

        // Fire the event twice — this is what `Event.Post` on the engine side does. The exe's walk
        // drops a handler's error (`0x5EB560` ignores `0x5A06B0`'s result): the post goes on, the
        // crash line is written once, and the repeat is only counted.
        let result: mercs2_luac::rt::Result<()> = h.eval("Event.Post('boom', {})");
        assert!(result.is_ok(), "a handler's error is dropped by the walk: {result:?}");
        let _: () = h.eval("Event.Post('boom', {})").unwrap();
        let counts = crate::attribution::handler_error_counts();
        assert!(
            counts.iter().any(|(site, msg, n)| *site == "Event.ScriptEvent" && msg.contains("kaboom") && *n == 2),
            "{counts:?}"
        );

        let host_borrow = host.borrow();
        let crashes: Vec<&String> = host_borrow
            .logs
            .iter()
            .filter(|m| m.starts_with("[mod-crash]"))
            .collect();
        assert_eq!(
            crashes.len(),
            1,
            "one crash line per throw: {:?}",
            host_borrow.logs
        );
        assert!(
            crashes[0].starts_with("[mod-crash] Event.ScriptEvent:"),
            "site must name Event.ScriptEvent: {}",
            crashes[0]
        );
        assert!(
            crashes[0].contains("kaboom"),
            "raised error must round-trip: {}",
            crashes[0]
        );
    }

    /// The exe pcalls each handler (`0x5EB560` -> `0x5A06B0`): one that errors does not stop the next, and a one-shot
    /// that errored is marked done like any other fire (its flag and refs are released after the call, error or not),
    /// so it is gone; a persistent one stays.
    #[test]
    fn a_failing_handler_does_not_stop_the_others_and_a_one_shot_is_gone() {
        let host = Rc::new(RefCell::new(RecordingHost::default()));
        let h = ScriptHost::bare().unwrap();
        h.register_engine(host.clone()).unwrap();
        h.eval::<()>(
            "ran = {}
             Event.Create(Event.ScriptEvent, {'two'}, function() error('first fails') end, {})
             Event.CreatePersistent(Event.ScriptEvent, {'two'}, function() ran[#ran+1] = 'second' end, {})
             Event.Create(Event.ScriptEvent, {'two'}, function() ran[#ran+1] = 'third' end, {})",
        )
        .unwrap();
        h.eval::<()>("Event.Post('two', {})").unwrap();
        h.eval::<()>("Event.Post('two', {})").unwrap();
        // Both posts: the persistent one ran twice, the third (one-shot) once, the failing one-shot only the first time.
        assert_eq!(h.eval::<String>("return table.concat(ran, ',')").unwrap(), "second,third,second");
        assert_eq!(h.live_event_handles(), 1);
    }

    #[test]
    fn attribution_survives_a_reentrant_borrow_without_panicking() {
        // A live cfunc-triggered callback can throw while the host is already `borrow_mut`-ed
        // higher in the stack. `emit_mod_crash` uses `try_borrow_mut` for exactly this: it
        // drops the log line rather than panicking. The point of this test is only that it
        // does not crash — behaviour there is graceful-degrade, not correct-attribution.
        let host = Rc::new(RefCell::new(RecordingHost::default()));
        let h = ScriptHost::bare().unwrap();
        h.register_engine(host.clone()).unwrap();
        let f = erroring_fn(&h, "error('busy')");

        let held = host.borrow_mut(); // simulate the reentrant frame
        let _: mercs2_luac::rt::Result<()> =
            crate::attribution::call_attributed(&f, (), "Test.Reentry");
        drop(held);
        // No crash line asserted (the drop is intentional under contention); the test asserts
        // reaching this line at all.
    }

    /// `Sys.GuidToString` is `sprintf("0x%08X")` (`0x5E4A40`): the text the shipped `OnStateChange` handlers compare with.
    #[test]
    fn guid_to_string_is_eight_upper_case_digits() {
        let h = host_with_bindings();
        assert_eq!(h.eval::<String>("return Sys.GuidToString(Sys.StringToGuid('0x28825d4c'))").unwrap(), "0x28825D4C");
        assert_eq!(h.eval::<String>("return Sys.GuidToString(Sys.StringToGuid('0xB637B'))").unwrap(), "0x000B637B");
    }

    /// Every shipped `OnStateChange` (`rg OnStateChange docs/mercs2-luacd/src`) is called as `0x4D41BA` calls it,
    /// `(guid, node, state)` as three handles, with the states its branches test; none raises.
    #[test]
    fn the_shipped_on_state_change_handlers_run_against_the_bindings() {
        use mercs2_luac::rt::{Function, IntoLua};
        let h = host_with_bindings();
        let hash = pandemic_hash_m2;
        let cases: [(&str, u32, u32); 14] = [
            ("fueltank", 0x1, 0x7687_DF41),
            ("fueltank", 0x1, 0x1234_5678),
            ("oilrig", 0x1, 0x2882_5D4C),
            ("oilrig", 0x1, 0x6946_83EB),
            ("shootinggallerytarget", 0x1, 0x7687_DF41),
            ("shootinggallerytarget", 0x1, 0xACB5_1200),
            ("islandfortress", 0xCF37_044A, 0x6946_83EB),
            ("treetrunk", 0x1, hash("FireDebrisState")),
            ("treetrunkpalm", 0x1, hash("FireDestroyedState")),
            ("materialanimation_largecanopy01", hash("Slice00"), hash("CollapseFireState")),
            ("materialanimation_largecanopy02", 0x1, hash("CollapseState")),
            ("materialanimation_treeplaza02", 0x1, hash("FireDebrisState")),
            ("treetrunk", 0x1, 0x1234_5678),
            ("islandfortress", 0x1, 0x6946_83EB),
        ];
        h.exec("import = function() end MrxLayerManager = {Remove = function() end} tTGLayers = {['0x000B637B'] = 'vz_state_mer_oilrig_pristine'} _tOilrigEvents = {} tFortressNodes = {}", "stubs").unwrap();
        h.exec("__made = 0 local create = Event.Create Event.Create = function(...) __made = __made + 1 return create(...) end", "count").unwrap();
        let mut failures = Vec::new();
        for (script, node, state) in cases {
            let path = format!("{}/corpus/mercs2-luacd/src/resident/{script}.lua", env!("CARGO_MANIFEST_DIR"));
            let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            h.exec(&src, script).unwrap();
            h.exec("if Init then Init() end Init = nil", "init").unwrap();
            let f: Function = h.eval("return OnStateChange").unwrap();
            let args = [0x000B_637Bu64, u64::from(node), u64::from(state)].map(|g| Guid(g).into_lua(h.lua()).unwrap());
            let before: i64 = h.eval("return __made").unwrap();
            if let Err(e) = f.call::<()>(mercs2_luac::rt::Variadic::from_iter(args)) {
                failures.push(format!("{script} state 0x{state:08X}: {e:?}"));
            }
            // The tree and material handlers compare the state (and the node) with `String.GetHash` results, which are
            // lightuserdata as in the exe (`0x5E43E1`), like the handles the machine passes: the matching ones start
            // their material animation (`Event.Create(Event.ObjectIsReady, ...)`), the others do nothing.
            if script.starts_with("treetrunk") || script.starts_with("materialanimation") {
                let made = h.eval::<i64>("return __made").unwrap() - before;
                let works = state != 0x1234_5678;
                if made != i64::from(works) {
                    failures.push(format!("{script} state 0x{state:08X}: {made} Event.Create calls, expected {}", u8::from(works)));
                }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    /// `String.GetHash` (`0x5E4340`) pushes the hash with Lua type word 2 (`0x5E43E1`): lightuserdata, the type of an
    /// engine handle. Each kind of consumer in the shipped scripts (`rg "GetHash|GetStringHash" docs/mercs2-luacd/src`).
    #[test]
    fn string_get_hash_is_a_lightuserdata_like_a_handle() {
        use mercs2_luac::rt::IntoLua;
        let h = host_with_bindings();
        let hash = pandemic_hash_m2("FireDebrisState");
        let handle = Guid(u64::from(hash)).into_lua(h.lua()).unwrap();
        h.lua().globals().set("engine_handle", handle).unwrap();
        // Compared with an engine-supplied handle (the six `OnStateChange` handlers; `GetFreebieStringIndex(tArgs[1])`).
        assert!(h.eval::<bool>("return String.GetHash('FireDebrisState') == engine_handle").unwrap());
        assert!(!h.eval::<bool>("return String.GetHash('FireDestroyedState') == engine_handle").unwrap());
        assert_eq!(h.eval::<String>("return type(String.GetHash('FireDebrisState'))").unwrap(), "userdata");
        // Compared with another result (`GetFactionByStringHash`, `uName` searches): the hash is case-folded.
        assert!(h.eval::<bool>("return String.GetHash('FireDebrisState') == String.GetHash('firedebrisstate')").unwrap());
        // A table key (`factionzone.lua:6`): a lightuserdata key is found by the engine's handle of the same value.
        assert!(h.eval::<bool>("local t = {[String.GetHash('FireDebrisState')] = 7} return t[engine_handle] == 7").unwrap());
        // `tostring` (`mrxsupportdata.lua:2350`) answers text; arithmetic on it raises, as on any userdata.
        assert!(h.eval::<bool>("return type(tostring(String.GetHash('X'))) == 'string'").unwrap());
        assert!(h.exec("return String.GetHash('X') + 1", "arith").is_err());
        // Handed to an engine binding that reads a handle (`islandfortress.lua:77`, `fueltank.lua:2`): the text is the hash.
        assert_eq!(h.eval::<String>("return Sys.GuidToString(String.GetHash('FireDebrisState'))").unwrap(), format!("0x{hash:08X}"));
        // `0x5E43DB`: the empty string hashes to 0 and is still pushed, a NULL lightuserdata, truthy and not nil.
        assert_eq!(h.eval::<String>("return type(String.GetHash(''))").unwrap(), "userdata");
        // `0x5E4366..0x5E4398`: no argument, nil or a table answers nil; a number is read as its text (`0x59FA40`).
        assert!(h.eval::<bool>("return String.GetHash() == nil and String.GetHash(nil) == nil and String.GetHash({}) == nil").unwrap());
        assert!(h.eval::<bool>("return String.GetHash(5) == String.GetHash('5')").unwrap());
    }

    /// `String.GetHash(s, true)` (`0x5E43FA..0x5E4456`, `wifpmcgarage.lua:692`): the string without its first and last byte.
    #[test]
    fn string_get_hash_with_a_true_second_argument_strips_the_ends() {
        let h = host_with_bindings();
        assert!(h.eval::<bool>("return String.GetHash('[abc]', true) == String.GetHash('abc')").unwrap());
        assert!(h.eval::<bool>("return String.GetHash('[abc]', true) ~= String.GetHash('[abc]')").unwrap());
        // Three bytes strip to one; two answer nil (`0x5E4410..0x5E441E`).
        assert!(h.eval::<bool>("return String.GetHash('[a]', true) == String.GetHash('a')").unwrap());
        assert!(h.eval::<bool>("return String.GetHash('ab', true) == nil").unwrap());
        // Only a boolean true takes the strip path (`0x59F6D0`): false, nil or another type hash the whole string.
        assert!(h.eval::<bool>("return String.GetHash('[abc]', false) == String.GetHash('[abc]') and String.GetHash('[abc]', 1) == String.GetHash('[abc]')").unwrap());
    }

    /// `ObjectState.GetStringHash` (`0x5D3180`): the same lightuserdata; nil for an absent argument or a hash of 0.
    #[test]
    fn object_state_get_string_hash_is_a_lightuserdata_or_nil() {
        use mercs2_luac::rt::IntoLua;
        let h = host_with_bindings();
        let handle = Guid(u64::from(pandemic_hash_m2("fx_EmitSmokeStack"))).into_lua(h.lua()).unwrap();
        h.lua().globals().set("engine_handle", handle).unwrap();
        assert!(h.eval::<bool>("return ObjectState.GetStringHash('fx_EmitSmokeStack') == engine_handle").unwrap());
        assert!(h.eval::<bool>("return ObjectState.GetStringHash('fx_EmitSmokeStack') == String.GetHash('fx_EmitSmokeStack')").unwrap());
        assert!(h.eval::<bool>("return ObjectState.GetStringHash() == nil and ObjectState.GetStringHash('') == nil").unwrap());
    }

    /// The engine bindings that read a hash (`0x5A0000`) take a lightuserdata and nothing else: a number is a failed read,
    /// which answers nil and does nothing (`0x5D2BEF..0x5D2C0F`, `0x5D2CE0`).
    #[test]
    fn hash_reading_bindings_take_a_lightuserdata_only() {
        use mercs2_luac::rt::IntoLua;
        let h = host_with_bindings();
        let guid = Guid(0x000B_637B).into_lua(h.lua()).unwrap();
        h.lua().globals().set("g", guid).unwrap();
        // A good read returns nothing; a bad one returns one nil.
        assert_eq!(h.eval::<i64>("return select('#', ObjectState.SetState(g, String.GetHash('Slice00'), String.GetHash('CollapseState')))").unwrap(), 0);
        assert_eq!(h.eval::<i64>("return select('#', ObjectState.SetState(g, 5, String.GetHash('CollapseState')))").unwrap(), 1);
        assert_eq!(h.eval::<i64>("return select('#', ObjectState.SetState(g, 'Slice00', 'CollapseState'))").unwrap(), 1);
        assert_eq!(h.eval::<i64>("return select('#', ObjectState.SendDamage(g, String.GetHash('Slice00'), 1))").unwrap(), 0);
        assert_eq!(h.eval::<i64>("return select('#', ObjectState.SendDamage(g, 5, 1))").unwrap(), 1);
        assert_eq!(h.eval::<i64>("return select('#', ObjectState.SendDamage(g, String.GetHash('Slice00'), 'x'))").unwrap(), 1);
        // An emitter call with hashes (`spyhunter.lua:130`) and a link lookup (`oilrig.lua:66`) take them without raising.
        h.exec("ObjectState.StartEmitter(g, String.GetHash('hp_fx_jetexhaust'), String.GetHash('fx'))", "emitter").unwrap();
        assert!(h.eval::<bool>("return ObjectState.GetLinkGuid(g, String.GetHash('hp_snap_oilrig_bld_buildingA')) == nil").unwrap());
    }
}
