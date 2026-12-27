//! Game-hook harness — TDD across the Lua↔engine seam.
//!
//! Each case runs a **real Mercenaries Lua hook pattern** (taken verbatim/near-verbatim from the
//! decompiled corpus `docs/mercs2-luacd`, cited per hook) against the actual `mercs2_script` binding
//! layer + a `HarnessHost` implementing [`mercs2_script::EngineHost`] with real backing state. A hook
//! passes when its engine effect / return matches what the game expects.
//!
//! This is deliberately a **work queue**: many hooks pass (the bodies are filled), some are RED (the
//! binding isn't wired yet — Vehicle/Sound, the condition-kind events). The catalog test tallies
//! pass/fail, writes `hook_coverage.json`, and asserts only a *minimum* pass count so progress is
//! measured and regressions caught while the RED list stays visible as the next work.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;

use mercs2_script::{EngineHost, ScriptHost};

// ---------------------------------------------------------------------------
//   HarnessHost — a real-enough engine behind the bindings
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Obj {
    name: String,
    alive: bool,
    health: f32,
    max_health: f32,
    labels: HashSet<String>,
    pos: [f32; 3],
    yaw: f32,
}

#[derive(Default)]
struct HarnessHost {
    /// The player mechanism (`mercs2_player::PlayerWorld`) — the roster, the profile/economy singleton
    /// and the callback registry. A real mechanism, not a stand-in, so these hooks cannot pass against
    /// a fake that has drifted from the crate under test. In a cell, as the hooks lend borrows of it.
    player: RefCell<mercs2_player::PlayerWorld>,
    objs: HashMap<u64, Obj>,
    next_guid: u64,
    named: HashMap<String, u64>,
    game_states: Vec<String>,
    autosaves: u32,
    logs: Vec<String>,
    // vehicle seats (stand-in for mercs2_vehicle)
    driver: HashMap<u64, u64>,    // vehicle -> driver rider
    rider_veh: HashMap<u64, u64>, // rider -> vehicle
    // audio (stand-in for mercs2_audio::AudioEngine)
    cues: Vec<(u64, String)>,
    next_voice: u64,
    music_states: HashSet<String>,
    current_music: String,
    // movement
    velocities: HashMap<u64, f32>,
    // AI mechanism (the recovered action ring + relation matrix + AiBehavior flags)
    ai: mercs2_ai::AiWorld,
    ai_states: HashMap<u64, mercs2_ai::AiBehavior>,
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
    /// The real widget tree the `_GuiInternal` binders drive.
    hud: mercs2_ui::WidgetTree,
    /// The live `ObjectFilter` handles (`ObjectFilter.Create`/`Copy`/`_GC`), the same registry the engine host holds.
    object_filters: mercs2_core::ObjectFilterRegistry,
    /// The pad bits of the frame: pressed, held, released (`EngineHost::set_pad_bits`).
    pad_bits: (u64, u64, u64),
    /// The guids that have an `Ai` row (`0x17BD1C8`); the agents live are `ai.records`.
    ai_rows: HashSet<u64>,
    /// The link count of each guid's physics owner; a guid not here has no owner.
    owner_links: HashMap<u64, usize>,
    /// The RuntimeNodeHealth rows (`0x017BEFC8`): `(node hash, current health)` per guid, in entry order.
    parts: HashMap<u64, Vec<(u32, f32)>>,
    /// The reporters' infraction records (`0x58DBB0`): the seven entries as `report_infractions` answers them.
    reporter_records: HashMap<u64, Vec<(&'static str, [f32; 2])>>,
}

impl HarnessHost {
    /// A host with one player character (guid 1, "Mattias", 100 HP) already in the world — enough for
    /// the Object/Player hooks to have something to act on, like a booted game.
    fn booted() -> Rc<RefCell<Self>> {
        let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
        let player_key = u64::from(guids.borrow_mut().mint_runtime());
        let mut h = HarnessHost {
            player: RefCell::new(mercs2_player::PlayerWorld::single_player(player_key)),
            guids,
            ..Default::default()
        };
        h.player.get_mut().profile.set_fuel_capacity(100);
        let g = h.spawn_obj("Mattias");
        // Possess the spawned character from slot 0, so `Player.Get*Character` resolve to it.
        mercs2_player::possession::attach_to_character(
            &mut h.player.get_mut().roster,
            0,
            g,
            mercs2_player::CheatFlags::default(),
        );
        h.velocities.insert(g, 3.5);
        Rc::new(RefCell::new(h))
    }

    /// Resolve the `Player.GetAnyCharacter` sentinel the way the engine's `GuidMap` does downstream.
    ///
    /// `GetAnyCharacter` performs **no lookup** — it pushes the constant `0xF0000000`
    /// (`player_code_map.md` §3.1, and §10.7 for the lightuserdata tag) — so a host that owns objects
    /// has to map it onto a real character before indexing. Without this, every one of the 223 shipped
    /// `Object.*(Player.GetAnyCharacter())` call sites misses and reads the "no such object" default.
    fn resolve(&self, guid: u64) -> u64 {
        if guid == mercs2_player::ANY_CHARACTER_SENTINEL {
            self.player.borrow().roster.local().map(|p| p.character).unwrap_or(guid)
        } else {
            guid
        }
    }

    fn spawn_obj(&mut self, name: &str) -> u64 {
        self.next_guid += 1;
        let g = self.next_guid;
        self.objs.insert(
            g,
            Obj {
                name: name.to_string(),
                alive: true,
                health: 100.0,
                max_health: 100.0,
                labels: HashSet::new(),
                pos: [0.0; 3],
                yaw: 0.0,
            },
        );
        if !name.is_empty() {
            self.named.insert(name.to_string(), g);
        }
        g
    }
}

impl EngineHost for HarnessHost {
    fn pg_spawn_from_camera(&mut self, _: &mercs2_script::CameraSpawnArgs) -> Result<u64, String> {
        Err("Pg.SpawnFromCamera: this harness host models no camera".to_string())
    }
    fn pg_find_point_from_camera(&mut self, _: &mercs2_script::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
        Err("Pg.FindPointFromCamera: this harness host models no camera".to_string())
    }
    fn log(&mut self, _source: &str, msg: &str) {
        self.logs.push(msg.to_string());
    }
    fn get_level_name(&self) -> String {
        "vz".into()
    }
    fn start_with_resources(&self) -> bool {
        false
    }
    fn guid_by_name(&mut self, name: &str) -> u64 {
        self.named.get(name).copied().unwrap_or(0)
    }
    fn pg_spawn(&mut self, spawn: &mercs2_script::SpawnArgs) -> Result<u64, String> {
        let mercs2_script::SpawnTemplate::Name(template) = &spawn.template else {
            return Err(format!("harness: spawn by template guid {:?} is not modelled", spawn.template));
        };
        let g = self.spawn_obj(template);
        if let Some(o) = self.objs.get_mut(&g) {
            o.pos = spawn.pos;
            o.yaw = spawn.yaw;
        }
        Ok(g)
    }
    fn object_set_name(&mut self, guid: u64, name: &str) {
        let guid = self.resolve(guid);
        if let Some(o) = self.objs.get_mut(&guid) {
            o.name = name.to_string();
        }
        self.named.insert(name.to_string(), guid);
    }
    fn object_set_position(&mut self, guid: u64, pos: [f32; 3]) {
        let guid = self.resolve(guid);
        if let Some(o) = self.objs.get_mut(&guid) {
            o.pos = pos;
        }
    }
    fn object_set_yaw(&mut self, guid: u64, yaw: f32) {
        let guid = self.resolve(guid);
        if let Some(o) = self.objs.get_mut(&guid) {
            o.yaw = yaw;
        }
    }
    fn object_get_position(&mut self, guid: u64) -> [f32; 3] {
        let guid = self.resolve(guid);
        self.objs.get(&guid).map(|o| o.pos).unwrap_or([0.0; 3])
    }
    fn object_get_yaw(&mut self, guid: u64) -> Option<f32> {
        let guid = self.resolve(guid);
        self.objs.get(&guid).map(|o| o.yaw)
    }
    fn teleport_hero(&mut self, _pos: [f32; 3]) {}
    fn guids(&self) -> Rc<RefCell<mercs2_core::GuidMap>> {
        self.guids.clone()
    }
    fn object_activation_state(&self, guid: u64) -> Option<u8> {
        self.guids.borrow().state(u32::try_from(guid).ok()?)
    }
    fn object_has_ai_row(&self, guid: u64) -> bool {
        self.ai_rows.contains(&guid)
    }
    fn object_ai_agent_live(&self, guid: u64) -> bool {
        u32::try_from(guid).is_ok_and(|g| self.ai.state_record(g).is_some_and(|r| r.state() == 1 && r.agent.is_some()))
    }
    fn object_physics_owner_links(&self, guid: u64) -> Option<usize> {
        self.owner_links.get(&guid).copied()
    }
    /// This host keeps no HibernationControl rows, so every key takes the default (`DAT_00DFDB5C`).
    fn object_hibernation_distance(&self, _guid: u64) -> f32 {
        -1.0
    }

    // The player concern is backed by the REAL mechanism, exactly as `Ai.*` is backed by a real
    // `mercs2_ai::AiWorld` here — so these hooks exercise `mercs2_player` rather than a hand-rolled
    // stand-in that can drift from it.
    fn hud(&mut self) -> Option<&mut mercs2_ui::WidgetTree> {
        Some(&mut self.hud)
    }
    fn hud_ref(&self) -> Option<&mercs2_ui::WidgetTree> {
        Some(&self.hud)
    }
    fn player_world(&mut self) -> Option<std::cell::RefMut<'_, mercs2_player::PlayerWorld>> {
        Some(self.player.borrow_mut())
    }
    fn player_world_ref(&self) -> Option<std::cell::Ref<'_, mercs2_player::PlayerWorld>> {
        Some(self.player.borrow())
    }

    // controller slots: slot 0 is the local player, with the input flags of its PlayerObject
    fn pad_state(&self, slot: u8) -> Option<mercs2_script::PadState> {
        if slot != 0 {
            return None;
        }
        let player = self.player.borrow();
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
        let player = self.player.borrow();
        (player.roster.local()?.guid == guid).then_some(0)
    }
    fn set_pad_bits(&mut self, pressed: u64, held: u64, released: u64) {
        self.pad_bits = (pressed, held, released);
    }

    // object health/life/labels
    fn object_health(&self, guid: u64) -> f32 {
        let guid = self.resolve(guid);
        self.objs.get(&guid).map(|o| o.health).unwrap_or(0.0)
    }
    fn object_has_health_record(&self, guid: u64) -> bool {
        self.objs.contains_key(&self.resolve(guid))
    }
    fn object_part_healths(&self, guid: u64) -> Option<Vec<(u32, f32)>> {
        let guid = self.resolve(guid);
        self.parts.get(&guid).cloned().or_else(|| self.objs.contains_key(&guid).then(Vec::new))
    }
    fn object_has_node_health(&self, guid: u64, node: u32) -> bool {
        self.parts.get(&self.resolve(guid)).is_some_and(|row| row.iter().any(|(n, _)| *n == node))
    }
    fn report_infractions(&self, reporter: u64) -> Option<Vec<(&'static str, [f32; 2])>> {
        self.reporter_records.get(&reporter).cloned()
    }
    fn object_set_health(&mut self, guid: u64, hp: f32) {
        let guid = self.resolve(guid);
        if let Some(o) = self.objs.get_mut(&guid) {
            o.health = hp;
            o.alive = hp > 0.0;
        }
    }
    fn object_max_health(&self, guid: u64) -> f32 {
        let guid = self.resolve(guid);
        self.objs.get(&guid).map(|o| o.max_health).unwrap_or(0.0)
    }
    fn object_is_alive(&self, guid: u64) -> bool {
        let guid = self.resolve(guid);
        self.objs.get(&guid).map(|o| o.alive).unwrap_or(false)
    }
    fn object_kill(&mut self, guid: u64) {
        let guid = self.resolve(guid);
        if let Some(o) = self.objs.get_mut(&guid) {
            o.alive = false;
            o.health = 0.0;
        }
    }
    fn object_revive(&mut self, guid: u64, _fraction: f32) {
        let guid = self.resolve(guid);
        if let Some(o) = self.objs.get_mut(&guid) {
            o.alive = true;
            o.health = o.max_health;
        }
    }
    fn object_remove(&mut self, guid: u64) {
        let guid = self.resolve(guid);
        self.objs.remove(&guid);
    }
    fn object_name(&self, guid: u64) -> String {
        let guid = self.resolve(guid);
        self.objs.get(&guid).map(|o| o.name.clone()).unwrap_or_default()
    }
    fn object_add_label(&mut self, guid: u64, label: &str) {
        let guid = self.resolve(guid);
        if let Some(o) = self.objs.get_mut(&guid) {
            o.labels.insert(label.to_string());
        }
    }
    fn object_remove_label(&mut self, guid: u64, label: &str) {
        let guid = self.resolve(guid);
        if let Some(o) = self.objs.get_mut(&guid) {
            o.labels.remove(label);
        }
    }
    fn object_has_label(&self, guid: u64, label: &str) -> bool {
        let guid = self.resolve(guid);
        self.objs.get(&guid).map(|o| o.labels.contains(label)).unwrap_or(false)
    }
    fn object_set_invincible(&mut self, _guid: u64, _on: bool, _reason: Option<&str>) {}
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
                // The `0xF0000000` any-character entry passes a player's character, as the engine host does.
                let any_player = f.use_players
                    || f.include.contains(&mercs2_player::ANY_CHARACTER_SENTINEL)
                    || f.exclude.contains(&mercs2_player::ANY_CHARACTER_SENTINEL);
                if any_player && self.player.borrow().roster.by_character(guid).is_some() {
                    return true;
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

    // sys
    fn sys_request_game_state(&mut self, state: &str) {
        self.game_states.push(state.to_string());
    }
    fn sys_request_autosave(&mut self) {
        self.autosaves += 1;
    }

    // vehicle (seat model)
    fn vehicle_driver(&self, veh: u64) -> u64 {
        self.driver.get(&veh).copied().unwrap_or(0)
    }
    fn vehicle_from_rider(&self, rider: u64) -> u64 {
        self.rider_veh.get(&rider).copied().unwrap_or(0)
    }
    fn vehicle_enter(&mut self, veh: u64, rider: u64, seat: &str) -> bool {
        if seat == "d" {
            self.driver.insert(veh, rider);
        }
        self.rider_veh.insert(rider, veh);
        true
    }
    fn vehicle_exit(&mut self, rider: u64) -> bool {
        if let Some(veh) = self.rider_veh.remove(&rider) {
            if self.driver.get(&veh) == Some(&rider) {
                self.driver.remove(&veh);
            }
            true
        } else {
            false
        }
    }

    // audio
    fn sound_cue(&mut self, emitter: u64, cue: &str) -> u64 {
        self.next_voice += 1;
        self.cues.push((emitter, cue.to_string()));
        self.next_voice
    }
    fn sound_add_music_state(&mut self, name: &str, _args: mercs2_script::MusicStateArgs) -> Result<(), String> {
        self.music_states.insert(name.to_string());
        Ok(())
    }
    fn sound_transition_music(&mut self, state: &str) -> bool {
        self.current_music = state.to_string();
        true
    }
    fn sound_lib_version(&self) -> i64 {
        12
    }

    // movement
    fn object_velocity(&self, guid: u64) -> f32 {
        let guid = self.resolve(guid);
        self.velocities.get(&guid).copied().unwrap_or(0.0)
    }

    fn ai_goal(&mut self, guid: u64, goal: &str, target: u64, at: Option<[f32; 3]>, _priority: mercs2_script::AiPriority<'_>) -> Option<i64> {
        // nobody in this host has an `Ai` record
        self.ai.give_goal(guid as u32, false, goal, target as u32, at, mercs2_ai::mind::SCRIPT_WEIGHT)
    }
    fn ai_direct_action(&mut self, guid: u64, action_hash: u32) -> bool {
        self.ai.direct_action(guid as u32, action_hash)
    }
    fn ai_set_relation(&mut self, from: u64, to: u64, value: i64) {
        self.ai.set_relation(from as u32, to as u32, value as i32);
    }
    fn ai_get_relation(&self, from: u64, to: u64) -> i64 {
        self.ai.get_relation(from as u32, to as u32) as i64
    }
    fn ai_set_state(&mut self, guid: u64, state: &str, on: bool) -> bool {
        self.ai_states.entry(guid).or_default().set_state(state, on)
    }
}

/// Build a booted host + a registered script host. Returns both so a hook can inspect engine state.
fn setup() -> (ScriptHost, Rc<RefCell<HarnessHost>>) {
    let host = HarnessHost::booted();
    let sh = ScriptHost::bare().expect("script host");
    sh.register_engine(host.clone()).expect("register");
    (sh, host)
}

// ---------------------------------------------------------------------------
//   Hook cases — real corpus patterns. Each panics (assert!) on failure.
// ---------------------------------------------------------------------------

// --- Player economy (xQ!L.lua: Player.SetCash/GetCash/SetFuel; mrxmissionflow) ---
fn h_player_cash_roundtrip() {
    let (sh, _h) = setup();
    let c: i64 = sh.eval("Player.SetCash(50000); return Player.GetCash()").unwrap();
    assert_eq!(c, 50000);
}
fn h_player_fuel_add() {
    let (sh, _h) = setup();
    let f: i64 = sh.eval("Player.SetFuel(100); Player.AddFuel(50); return Player.GetFuel()").unwrap();
    assert_eq!(f, 150);
}
fn h_player_any_character_nonnil() {
    let (sh, _h) = setup();
    let ok: bool = sh.eval("return Player.GetAnyCharacter() ~= nil").unwrap();
    assert!(ok, "GetAnyCharacter must return the booted player character, not nil");
}
fn h_player_secondary_is_nil_singleplayer() {
    let (sh, _h) = setup();
    let is_nil: bool = sh.eval("return Player.GetSecondaryCharacter() == nil").unwrap();
    assert!(is_nil);
}

/// The exe's event-kind table (`0xD1226C`) has 16 GUI rows; every one is an `Event.<name>` constant,
/// and the field names of the events' tables (`PrimaryClipSize`, `PosX`, `Cash`, ...) are not kinds.
#[test]
fn the_sixteen_gui_kinds_exist_and_field_names_do_not() {
    use mercs2_script::GuiEvent;
    let (sh, _h) = setup();
    for e in GuiEvent::ALL {
        let kind: i64 = sh.eval(&format!("return Event.{}", e.name())).unwrap();
        assert_eq!(kind, e.kind(), "{}", e.name());
    }
    let kinds: std::collections::BTreeSet<i64> = GuiEvent::ALL.iter().map(|e| e.kind()).collect();
    assert_eq!(kinds.len(), 16, "the 16 kinds are distinct");
    for stray in [
        "PrimaryClipSize", "PrimaryCurrentAmmo", "PrimaryStoredAmmo", "ExplosivesCurrentAmmo", "ExplosivesStoredAmmo",
        "FactionTexture", "Cash", "PosX", "PosZ", "ButtonPress", "ButtonReleased",
    ] {
        let is_nil: bool = sh.eval(&format!("return Event.{stray} == nil")).unwrap();
        assert!(is_nil, "Event.{stray} is not an event kind");
    }
}

/// The generic fire path: every registration of the kind for that owner runs with its callback args
/// then the posted args, the other owner's does not, and a persistent handler stays registered.
#[test]
fn a_gui_event_reaches_its_owners_handlers_with_the_posted_args() {
    use mercs2_script::{GuiArg, GuiEvent};
    let (sh, _h) = setup();
    sh.exec(
        r#"_got = {}
           _a = Player.GetAnyCharacter()
           Event.CreatePersistent(Event.GuiVehicleNameUpdate, {_a}, function(w, name, n, flag, t)
             _got[#_got + 1] = {w = w, name = name, n = n, flag = flag, f = t.F, absent = t.G}
           end, {"widget"})
           Event.CreatePersistent(Event.GuiVehicleNameUpdate, {0x77}, function() _got.wrong = true end, {})"#,
        "gui_fire",
    )
    .unwrap();
    let owner: u64 = sh.eval::<mercs2_script::Guid>("return _a").unwrap().raw();
    let args = [GuiArg::Str("Truck".into()), GuiArg::Num(2.5), GuiArg::Bool(true), GuiArg::Table(vec![("F", Some(7.0)), ("G", None)])];
    assert_eq!(sh.fire_gui_event(GuiEvent::VehicleNameUpdate, Some(owner), &args).unwrap(), 1);
    assert_eq!(sh.fire_gui_event(GuiEvent::VehicleNameUpdate, Some(owner), &args).unwrap(), 1, "persistent");
    let (n, w, name, v, flag, f, absent, wrong): (i64, String, String, f64, bool, f64, bool, bool) = sh
        .eval(
            r#"local g = _got[1]
               return #_got, g.w, g.name, g.n, g.flag, g.f, g.absent == nil, _got.wrong == true"#,
        )
        .unwrap();
    assert_eq!((n, w.as_str(), name.as_str(), v, flag, f, absent, wrong), (2, "widget", "Truck", 2.5, true, 7.0, true, false));
}

/// `Event.Timer` is no row of the exe's event-kind table, so it reads nil, and `Event.Create` of a
/// non-number kind registers nothing and returns nil without raising (`0x5F6742`), as the one
/// `antiair.lua:364` call does.
#[test]
fn a_kind_the_exe_lacks_registers_nothing() {
    let (sh, _h) = setup();
    let (timer_nil, made_nil, persistent_nil): (bool, bool, bool) = sh
        .eval(
            r#"local a = Player.GetAnyCharacter()
               local made = Event.Create(Event.Timer, {1}, function() end, {0})
               local p = Event.CreatePersistent(Event.Timer, {1}, function() end, {0})
               return Event.Timer == nil, made == nil, p == nil"#,
        )
        .unwrap();
    assert!(timer_nil && made_nil && persistent_nil);
}

/// The reticle's and the equip event's registrations parse at `Event.Create` (`0x5EB480` calls vtable
/// slot 0 at `0x5EB4EF`): the character they cache is the one the player has then, not at the first
/// tick; a parse that is false (no owner, no player, a player with no character) registers nothing and
/// `Event.Create` returns nil (`0x5F69CD`); a callback that is no function does the same (`0x5F67E5`).
#[test]
fn a_gui_registration_parses_at_create() {
    use mercs2_script::{GuiEvent, GuiTick};
    let (sh, h) = setup();
    sh.exec(
        r#"_p = Player.GetPrimaryPlayer()
           _r = Event.CreatePersistent(Event.GuiReticleUpdate, {_p}, function() end, {})
           _e = Event.CreatePersistent(Event.GuiWeaponEquippedUpdate, {_p}, function() end, {})"#,
        "gui_parse",
    )
    .unwrap();
    let (r_made, e_made): (bool, bool) = sh.eval("return _r ~= nil, _e ~= nil").unwrap();
    assert!(r_made && e_made, "a player with a character registers");
    let owner: u64 = sh.eval::<mercs2_script::Guid>("return _p").unwrap().raw();
    let at_create = h.borrow().player.borrow().roster.by_guid(owner).unwrap().character;
    assert_ne!(at_create, 0);
    // The player changes character after the registrations were made.
    h.borrow_mut().player.get_mut().roster.by_guid_mut(owner).unwrap().character = at_create + 1;
    for event in [GuiEvent::ReticleUpdate, GuiEvent::WeaponEquippedUpdate] {
        let mut seen = Vec::new();
        sh.update_gui_event(
            event,
            owner,
            &mut |record| {
                seen.push((record[0], record[1]));
                Ok(GuiTick::Idle)
            },
            &mut |_| Ok(Vec::new()),
        )
        .unwrap();
        assert_eq!(seen, [(owner as u32, at_create as u32)], "{event:?}: the record keeps the Create-time character");
    }
    // The registered reticle record is the parse's: the first update sees +0x2C = 1.
    let mut flags = 0;
    sh.update_gui_event(
        GuiEvent::ReticleUpdate,
        owner,
        &mut |record| {
            flags = record[3];
            Ok(GuiTick::Idle)
        },
        &mut |_| Ok(Vec::new()),
    )
    .unwrap();
    assert_eq!(flags, 1);

    // A parse that is false registers nothing and returns nil.
    let (no_owner, not_a_player, wrong_kind_arg, no_function): (bool, bool, bool, bool) = sh
        .eval(
            r#"local function f() end
               local a = Event.CreatePersistent(Event.GuiReticleUpdate, {}, f, {})
               local b = Event.CreatePersistent(Event.GuiWeaponEquippedUpdate, {0x77}, f, {})
               local c = Event.CreatePersistent(Event.GuiReticleUpdate, {"not a guid"}, f, {})
               local d = Event.CreatePersistent(Event.GuiReticleUpdate, {_p}, "not a function", {})
               return a == nil, b == nil, c == nil, d == nil"#,
        )
        .unwrap();
    assert!(no_owner && not_a_player && wrong_kind_arg && no_function);
    h.borrow_mut().player.get_mut().roster.by_guid_mut(owner).unwrap().character = 0;
    let no_character: bool = sh.eval("return Event.CreatePersistent(Event.GuiReticleUpdate, {_p}, function() end, {}) == nil").unwrap();
    assert!(no_character, "a player with no character is no registration");
    assert_eq!(sh.gui_owners(GuiEvent::ReticleUpdate), [owner], "only the first registration exists");
}

/// The equip update's post carries the table its push built, every field with the Lua type the exe's
/// setters give it (an int is a light userdata, 0 included), an empty table when the push sets no field;
/// an update of a kind with no ported parse is a hard error.
#[test]
fn an_update_posts_the_payload_the_exe_builds() {
    use mercs2_script::{GuiArg, GuiEvent, GuiField, GuiTick};
    let (sh, _h) = setup();
    sh.exec(
        r#"_p = Player.GetPrimaryPlayer()
           _got = {}
           Event.CreatePersistent(Event.GuiWeaponEquippedUpdate, {_p}, function(w, t) _got[#_got + 1] = t end, {"widget"})"#,
        "gui_payload",
    )
    .unwrap();
    let owner: u64 = sh.eval::<mercs2_script::Guid>("return _p").unwrap().raw();
    let fields = vec![
        ("uNewCurrentGun", GuiField::Handle(0)),
        ("sReticleType", GuiField::Str("None")),
        ("uNewCurrentGunGuid", GuiField::Handle(0x20BA_0458)),
        ("bReticleCrosshair", GuiField::Bool(true)),
        ("nMaxLockOnRadius", GuiField::Num(3.0)),
    ];
    let n = sh
        .update_gui_event(GuiEvent::WeaponEquippedUpdate, owner, &mut |_| Ok(GuiTick::Post), &mut |_| Ok(vec![GuiArg::Record(fields.clone())]))
        .unwrap();
    assert_eq!(n, 1);
    let (kind0, zero_is_userdata, kind_guid, name, crosshair, radius): (String, bool, String, String, bool, f64) = sh
        .eval(
            r#"local t = _got[1]
               return type(t.uNewCurrentGun), t.uNewCurrentGun ~= nil, type(t.uNewCurrentGunGuid), t.sReticleType, t.bReticleCrosshair, t.nMaxLockOnRadius"#,
        )
        .unwrap();
    assert_eq!((kind0.as_str(), zero_is_userdata, kind_guid.as_str(), name.as_str(), crosshair, radius), ("userdata", true, "userdata", "None", true, 3.0));
    // An empty table is still a table: the exe's push always makes one (0x514F10).
    sh.update_gui_event(GuiEvent::WeaponEquippedUpdate, owner, &mut |_| Ok(GuiTick::Post), &mut |_| Ok(vec![GuiArg::Record(Vec::new())])).unwrap();
    let empty: bool = sh.eval("return type(_got[2]) == 'table' and next(_got[2]) == nil").unwrap();
    assert!(empty);
    assert!(
        sh.update_gui_event(GuiEvent::HealthUpdate, owner, &mut |_| Ok(GuiTick::Idle), &mut |_| Ok(Vec::new())).is_err(),
        "no update is modelled for a kind without a ported parse"
    );
}

/// The checkers post only on change, per registration: an unchanged observation posts nothing, a
/// second registration starts from its own initial record, and ammo's raw-vs-stored compare is kept.
#[test]
fn a_gui_checker_posts_on_change_per_registration() {
    use mercs2_script::{GuiEvent, GuiObservation};
    let (sh, _h) = setup();
    sh.exec(
        r#"_a = Player.GetAnyCharacter()
           _h = {}
           _m = {}
           Event.CreatePersistent(Event.GuiHealthUpdate, {_a}, function(w, cur, max, v) _h[#_h + 1] = {cur, max, v} end, {1})
           Event.CreatePersistent(Event.GuiAmmoUpdate, {_a}, function(w, t) _m[#_m + 1] = t end, {1})"#,
        "gui_check",
    )
    .unwrap();
    let owner: u64 = sh.eval::<mercs2_script::Guid>("return _a").unwrap().raw();
    let health = |cur: f32, max: f32, veh: u32| GuiObservation {
        observed: vec![cur.to_bits(), max.to_bits(), veh],
        stored: vec![cur.to_bits(), max.to_bits(), veh],
    };
    // The initial record is {0, 1, false}: observing exactly that posts nothing.
    let n = sh.check_gui_event(GuiEvent::HealthUpdate, owner, &mut |_| health(0.0, 1.0, 0)).unwrap();
    assert_eq!(n, 0);
    assert_eq!(sh.check_gui_event(GuiEvent::HealthUpdate, owner, &mut |_| health(80.0, 100.0, 0)).unwrap(), 1);
    assert_eq!(sh.check_gui_event(GuiEvent::HealthUpdate, owner, &mut |_| health(80.0, 100.0, 0)).unwrap(), 0, "unchanged");
    assert_eq!(sh.check_gui_event(GuiEvent::HealthUpdate, owner, &mut |_| health(80.0, 100.0, 1)).unwrap(), 1, "bVehicle flipped");
    let (n, a, b, c): (i64, f64, f64, bool) = sh
        .eval("return #_h, _h[1][1], _h[1][2], _h[2][3]")
        .unwrap();
    assert_eq!((n, a, b, c), (2, 80.0, 100.0, true));

    // Ammo: the table carries the record's seven ints; the Explosives fields are absent when negative.
    let ammo = |raw: [i32; 7], mult: i32| GuiObservation {
        observed: raw.map(|v| v as u32).to_vec(),
        stored: [raw[0] * mult, raw[1] * mult, raw[2] * mult, raw[3], raw[4], raw[5], raw[6]].map(|v| v as u32).to_vec(),
    };
    assert_eq!(sh.check_gui_event(GuiEvent::AmmoUpdate, owner, &mut |_| ammo([0; 7], 1)).unwrap(), 0, "initial record is zeros");
    assert_eq!(sh.check_gui_event(GuiEvent::AmmoUpdate, owner, &mut |_| ammo([30, 90, 30, -1, -1, -1, -1], 1)).unwrap(), 1);
    assert_eq!(sh.check_gui_event(GuiEvent::AmmoUpdate, owner, &mut |_| ammo([30, 90, 30, -1, -1, -1, -1], 1)).unwrap(), 0);
    // A multiplier other than 1 never matches its own stored record, so it posts every check (0x5EE6B6).
    assert_eq!(sh.check_gui_event(GuiEvent::AmmoUpdate, owner, &mut |_| ammo([31, 90, 30, -1, -1, -1, -1], 2)).unwrap(), 1);
    assert_eq!(sh.check_gui_event(GuiEvent::AmmoUpdate, owner, &mut |_| ammo([31, 90, 30, -1, -1, -1, -1], 2)).unwrap(), 1);
    let (cur, stored, clip, hold, expl_cur, expl_stored): (f64, f64, f64, f64, bool, bool) = sh
        .eval(
            r#"local t = _m[1]
               return t.PrimaryCurrentAmmo, t.PrimaryStoredAmmo, t.PrimaryClipSize, t.HolsteredPrimaryCurrentAmmo,
                      t.ExplosivesCurrentAmmo == nil, t.ExplosivesStoredAmmo == nil"#,
        )
        .unwrap();
    assert_eq!((cur, stored, clip, hold, expl_cur, expl_stored), (30.0, 90.0, 30.0, -1.0, true, true));
    // A posted Explosives value of zero or more is present.
    assert_eq!(sh.check_gui_event(GuiEvent::AmmoUpdate, owner, &mut |_| ammo([30, 90, 30, -1, -1, 4, 0], 1)).unwrap(), 1);
    let (e1, e2): (f64, f64) = sh.eval("local t = _m[#_m] return t.ExplosivesCurrentAmmo, t.ExplosivesStoredAmmo").unwrap();
    assert_eq!((e1, e2), (4.0, 0.0));
}

/// `Player.GetViewportId` (`0x005DAF10`): 0 without a record, 1 for a joined local player whatever its
/// slot, -1 for a remote or unjoined one.
#[test]
fn player_viewport_id_is_the_retail_answer() {
    let (sh, _h) = setup();
    let v: i64 = sh.eval("return Player.GetViewportId(Player.GetPrimaryPlayer())").unwrap();
    assert_eq!(v, 1, "a joined local player answers 1");
    let v: i64 = sh.eval("return Player.GetViewportId()").unwrap();
    assert_eq!(v, 0, "an absent argument looks up guid 0: no record answers 0");
    let v: i64 = sh.eval("local p = Player.GetPrimaryPlayer(); Player.BindToRemote(0); return Player.GetViewportId(p)").unwrap();
    assert_eq!(v, -1, "a remote record answers -1");
    let v: i64 = sh.eval("local p = Player.GetPrimaryPlayer(); Player.Unbind(0); return Player.GetViewportId(p)").unwrap();
    assert_eq!(v, -1, "an unjoined local record answers -1");
}

/// `_GuiInternal.ActivateWidget` (`0x005B5B50`): the id reader `0x005A0000` and the boolean reader
/// `0x0059F6D0` answer 0 for an absent argument, and the binder then answers nil and activates nothing;
/// an explicit nil boolean reads as false.
#[test]
fn activate_widget_absent_argument_activates_nothing() {
    let (sh, h) = setup();
    let slot = mercs2_ui::ViewportSlot { left: 0, top: 0, right: 1600, bottom: 900 };
    h.borrow_mut().hud.set_viewports(mercs2_ui::ViewportTable { slots: vec![slot, slot], primary: 0, aspect: 1.0, layout: 1 }).unwrap();
    let id: i64 = sh.eval("return _GuiInternal.CreateWidget()").unwrap();
    let r: mercs2_luac::rt::MultiValue = sh.eval(&format!("return _GuiInternal.ActivateWidget({id})")).unwrap();
    assert_eq!(r.len(), 1, "an absent boolean answers one nil");
    assert!(!h.borrow().hud.get(id as u64).unwrap().activating, "an absent boolean activates nothing");
    sh.exec(&format!("_GuiInternal.ActivateWidget({id}, true)"), "@activate").unwrap();
    assert!(h.borrow().hud.get(id as u64).unwrap().activating, "true queues the activation");
    sh.exec(&format!("_GuiInternal.ActivateWidget({id}, nil)"), "@deactivate").unwrap();
    assert!(h.borrow().hud.get(id as u64).unwrap().deactivating, "an explicit nil reads as false");
}

/// `_GuiInternal.SetWidgetUseNewRescale` (`0x005B6EE0` → `0x00627C00`) writes `+0xD1` down the child
/// subtree; the boot chunk at `0x00BB65C8` sets `_GuiInternal.nVersion = 2`.
#[test]
fn set_widget_use_new_rescale_marks_the_subtree() {
    let (sh, h) = setup();
    let version: i64 = sh.eval("return _GuiInternal.nVersion").unwrap();
    assert_eq!(version, 2);
    let (parent, child): (i64, i64) = sh.eval("local p = _GuiInternal.CreateWidget(); local c = _GuiInternal.CreateWidget(); _GuiInternal.AddWidgetChild(p, c); return p, c").unwrap();
    sh.exec(&format!("_GuiInternal.SetWidgetUseNewRescale({parent}, true)"), "@rescale").unwrap();
    assert!(h.borrow().hud.get(parent as u64).unwrap().use_new_rescale);
    assert!(h.borrow().hud.get(child as u64).unwrap().use_new_rescale);
}

/// `GuiSetDialogBoxMode` (`0x0060F110`) / `GuiSetSupportMenuMode` (`0x0060EF90`): a userdata handle naming a
/// joined player and nil or a boolean reaches the install thunk and answers true; the handler it installs
/// carries the function's mask and flag, and a second `true` removes it (Xbox 360 twin `FUN_8243AD38`). A
/// missing argument, a non-boolean, a non-handle or an unknown player answers false and touches nothing.
#[test]
fn gui_mode_cfunctions_install_the_input_capture_handler() {
    use mercs2_player::InputCapture;
    let (sh, h) = setup();
    let ok: bool = sh.eval("return GuiSetDialogBoxMode(Player.GetLocalPlayer(), true)").unwrap();
    assert!(ok);
    assert_eq!(h.borrow().player.borrow().input_capture(), Some(InputCapture { mask: 0x101ffe, flag: false }));
    let ok: bool = sh.eval("return GuiSetSupportMenuMode(Player.GetLocalPlayer(), true)").unwrap();
    assert!(ok);
    assert_eq!(h.borrow().player.borrow().input_capture(), None, "a handler already installed is removed");
    let ok: bool = sh.eval("return GuiSetSupportMenuMode(Player.GetLocalPlayer(), true)").unwrap();
    assert!(ok);
    assert_eq!(h.borrow().player.borrow().input_capture(), Some(InputCapture { mask: 0x7ffffe, flag: true }));
    let ok: bool = sh.eval("return GuiSetSupportMenuMode(Player.GetLocalPlayer(), nil)").unwrap();
    assert!(ok);
    assert_eq!(h.borrow().player.borrow().input_capture(), None);
    for call in [
        "GuiSetDialogBoxMode(Player.GetLocalPlayer())",
        "GuiSetDialogBoxMode(Player.GetLocalPlayer(), 1)",
        "GuiSetDialogBoxMode(nil, true)",
        "GuiSetDialogBoxMode(5, true)",
        "GuiSetDialogBoxMode(Player.GetLocalPlayer(), \"x\")",
    ] {
        let ok: bool = sh.eval(&format!("return {call}")).unwrap();
        assert!(!ok, "{call}");
        assert_eq!(h.borrow().player.borrow().input_capture(), None, "{call}");
    }
}

/// `_GuiInternal.SetWidgetFullscreen` (`0x005B6BC0`): the first letter lower-cased picks the mode (f 1, l 2,
/// o 0, p 3), a boolean sets 1 or 0 unless the mode's non-zero state already agrees, an unknown id or an
/// argument that is neither answers one nil.
#[test]
fn set_widget_fullscreen_reads_the_first_letter() {
    use mercs2_ui::Fullscreen;
    let (sh, h) = setup();
    let slot = mercs2_ui::ViewportSlot { left: 0, top: 0, right: 1600, bottom: 900 };
    h.borrow_mut().hud.set_viewports(mercs2_ui::ViewportTable { slots: vec![slot, slot], primary: 0, aspect: 1.0, layout: 1 }).unwrap();
    let id: i64 = sh.eval("return _GuiInternal.CreateWidget()").unwrap();
    for (arg, want) in [
        ("\"Pan and scan\"", Fullscreen::PanAndScan),
        ("\"letterbox\"", Fullscreen::Letterbox),
        ("true", Fullscreen::Letterbox),
        ("\"Full\"", Fullscreen::On),
        ("false", Fullscreen::Off),
        ("true", Fullscreen::On),
        ("\"Xyz\"", Fullscreen::On),
        ("7", Fullscreen::On),
        ("\"Off\"", Fullscreen::Off),
    ] {
        sh.exec(&format!("_GuiInternal.SetWidgetFullscreen({id}, {arg})"), "@fullscreen").unwrap();
        assert_eq!(h.borrow().hud.get(id as u64).unwrap().fullscreen, want, "after {arg}");
    }
    let r: mercs2_luac::rt::MultiValue = sh.eval("return _GuiInternal.SetWidgetFullscreen(99999, true)").unwrap();
    assert_eq!(r.len(), 1, "an unknown id answers one nil");
    let r: mercs2_luac::rt::MultiValue = sh.eval(&format!("return _GuiInternal.SetWidgetFullscreen({id}, {{}})")).unwrap();
    assert_eq!(r.len(), 1, "a table is neither a boolean nor a string");
}

/// `_GuiInternal.SetImageTexture` (`0x005B7110`) stores a hash at the widget's `+0x130` (`0x006B8800`): a
/// string's `Hash_String` (`0x0059FB00`), a number's as its `%.14g` text (`0x00634470`), a light userdata's own
/// value (`0x005AE130` -> `0x005A0000`), 0 for an empty string, nil or any other type.
#[test]
fn set_image_texture_holds_a_name_hash_or_a_handle() {
    use mercs2_formats::hash::pandemic_hash_m2;
    use mercs2_luac::rt::{LightUserData, Value};
    let (sh, h) = setup();
    let id: i64 = sh.eval("return _GuiInternal.CreateImageWidget()").unwrap();
    sh.lua().globals().set("uCarbineIcon", Value::LightUserData(LightUserData(0x0E54_22C8usize as *mut std::ffi::c_void))).unwrap();
    for (arg, want) in [
        ("\"global_gui_hud02\"", pandemic_hash_m2("global_gui_hud02")),
        ("uCarbineIcon", 0x0E54_22C8),
        ("0", pandemic_hash_m2("0")),
        ("1.5", pandemic_hash_m2("1.5")),
        ("\"\"", 0),
        ("\"Global_GUI_HUD02\"", pandemic_hash_m2("global_gui_hud02")),
        ("true", 0),
        ("uCarbineIcon", 0x0E54_22C8),
        ("nil", 0),
        ("{}", 0),
    ] {
        sh.exec(&format!("_GuiInternal.SetImageTexture({id}, {arg})"), "@texture").unwrap();
        assert_eq!(h.borrow().hud.get(id as u64).unwrap().image.as_ref().unwrap().texture, want, "after {arg}");
    }
}

/// `_GuiInternal.SetTextJustification` (`0x005B83E0`) stores l 0, r 1, c 2 from the lower-cased first
/// letter; a widget that is not Text, or an unknown id, answers nil, as does `GetTextJustification`
/// (`0x005B84F0`), which answers the word "left" / "right" / "center" (`0x00BB65F4`, `0x00BB65FC`, `0x00BB6604`).
#[test]
fn text_justification_is_l0_r1_c2() {
    let (sh, _h) = setup();
    let id: i64 = sh.eval("return _GuiInternal.CreateTextWidget()").unwrap();
    for (arg, want) in [("\"Right\"", "right"), ("\"CENTER\"", "center"), ("\"left\"", "left"), ("\"x\"", "left"), ("\"c\"", "center"), ("5", "center")] {
        sh.exec(&format!("_GuiInternal.SetTextJustification({id}, {arg})"), "@justify").unwrap();
        let got: String = sh.eval(&format!("return _GuiInternal.GetTextJustification({id})")).unwrap();
        assert_eq!(got, want, "after {arg}");
    }
    let plain: i64 = sh.eval("return _GuiInternal.CreateWidget()").unwrap();
    let r: mercs2_luac::rt::MultiValue = sh.eval(&format!("return _GuiInternal.SetTextJustification({plain}, 'r')")).unwrap();
    assert_eq!(r.len(), 1, "a Container is not a Text widget");
    let r: mercs2_luac::rt::MultiValue = sh.eval(&format!("return _GuiInternal.GetTextJustification({plain})")).unwrap();
    assert_eq!(r.len(), 1);
    let nothing: bool = sh.eval("return _GuiInternal.GetTextJustification(99999) == nil").unwrap();
    assert!(nothing);
}

/// `Object.GetYaw` (`0x005CC4E0`) pushes one nil in each of retail's three cases: no argument (`0x005CC500`–
/// `0x005CC508`, `jg 0x005CC521`), an argument `FUN_0059FF50` reads as no guid (a number or a string;
/// `0x005CC51F`), and a guid GetTransform finds no row for (`0x005CC563` → `0x005CC5B0`). A live object answers
/// its heading.
#[test]
fn object_get_yaw_answers_nil_in_the_three_retail_cases() {
    let (sh, _h) = setup();
    let nil_only = |src: &str| {
        let r: mercs2_luac::rt::MultiValue = sh.eval(src).unwrap();
        let v: Vec<mercs2_luac::rt::Value> = r.into_iter().collect();
        assert!(matches!(v.as_slice(), [mercs2_luac::rt::Value::Nil]), "{src}: {v:?}");
    };
    nil_only("return Object.GetYaw()");
    nil_only("return Object.GetYaw(1)");
    nil_only("return Object.GetYaw(\"Mattias\")");
    let y: f32 = sh.eval("local u = Player.GetAnyCharacter(); Object.SetYaw(u, 30); return Object.GetYaw(u)").unwrap();
    assert_eq!(y, 30.0, "a live object answers its heading");
    nil_only("local u = Player.GetAnyCharacter(); Object.Remove(u); return Object.GetYaw(u)");
}

// --- Object life/labels/health (collectable.lua: Object.IsAlive/Kill/HasLabel; enemyblippable) ---
fn h_object_isalive_player() {
    let (sh, _h) = setup();
    let alive: bool = sh.eval("return Object.IsAlive(Player.GetAnyCharacter())").unwrap();
    assert!(alive);
}
fn h_object_kill_then_dead() {
    let (sh, _h) = setup();
    // collectable.lua OnContextAction: Object.Kill(oSelf.uGuid)
    let alive: bool = sh
        .eval("local u = Player.GetAnyCharacter(); Object.Kill(u); return Object.IsAlive(u)")
        .unwrap();
    assert!(!alive, "killed object must not be alive");
}
fn h_object_haslabel_add_remove() {
    let (sh, _h) = setup();
    // collectable.lua: Object.HasLabel(uGuid, "CollectableInvalidated")
    let (a, b): (bool, bool) = sh
        .eval(
            r#"local u = Player.GetAnyCharacter()
               Object.AddLabel(u, "CollectableInvalidated")
               local a = Object.HasLabel(u, "CollectableInvalidated")
               Object.RemoveLabel(u, "CollectableInvalidated")
               local b = Object.HasLabel(u, "CollectableInvalidated")
               return a, b"#,
        )
        .unwrap();
    assert!(a && !b, "label add/remove roundtrip failed: {a} {b}");
}
fn h_object_gethealth() {
    let (sh, _h) = setup();
    let hp: f32 = sh.eval("return Object.GetHealth(Player.GetAnyCharacter())").unwrap();
    assert_eq!(hp, 100.0);
}
fn h_object_setinvincible_reason_arg() {
    let (sh, _h) = setup();
    // mrxguihudmessage.lua: Object.SetInvincible(Player.GetLocalCharacter(), false, "Fanfare")
    sh.exec(
        r#"Object.SetInvincible(Player.GetLocalCharacter(), false, "Fanfare")"#,
        "@setinvincible",
    )
    .unwrap();
}

// --- The MrxUtil.SpawnActor recipe (mrxutil.lua:463-490) ---
fn h_spawnactor_recipe() {
    let (sh, host) = setup();
    // The handle comes back as lightuserdata (see `mercs2_script::Guid`), so read it as a `Guid` —
    // reading it as `i64` is what only a script doing arithmetic on a handle would need, and none does.
    let guid: mercs2_script::Guid = sh
        .eval(
            r#"local uGuid = Pg.GetGuidByName("HqInterior")
               if not uGuid then uGuid = Pg.Spawn("PmcHqInterior", 0,0,0, 0, false, true) end
               Object.SetName(uGuid, "HqInterior")
               Object.SetPosition(uGuid, 3750, 450, -3840)
               return uGuid"#,
        )
        .unwrap();
    assert!(guid.is_some());
    let hb = host.borrow();
    let g = *hb.named.get("HqInterior").expect("named");
    assert_eq!(hb.objs[&g].pos, [3750.0, 450.0, -3840.0]);
}

// --- Event: ScriptEvent (moonpatrol.lua mpPlayerLeft; oilcon020 "PDA Open") ---
fn h_event_scriptevent_fires() {
    let (sh, _h) = setup();
    let fired: bool = sh
        .eval(
            r#"_fired = false
               Event.Create(Event.ScriptEvent, {"mpPlayerLeft"}, function() _fired = true end)
               Event.Post("mpPlayerLeft")
               return _fired"#,
        )
        .unwrap();
    assert!(fired, "ScriptEvent handler did not fire on Post");
}
fn h_event_scriptevent_filter_gates() {
    let (sh, _h) = setup();
    // real filter form: Event.Create(Event.ScriptEvent, {name, function(tData) ... end}, cb, args)
    let (wrong, right): (bool, bool) = sh
        .eval(
            r#"_hits = 0
               Event.CreatePersistent(Event.ScriptEvent,
                 {"pjoin", function(tData) return tData == 7 end},
                 function() _hits = _hits + 1 end)
               Event.Post("pjoin", 3)   -- filtered out
               local wrong = (_hits == 0)
               Event.Post("pjoin", 7)   -- passes
               local right = (_hits == 1)
               return wrong, right"#,
        )
        .unwrap();
    assert!(wrong && right, "filter gating wrong: filtered={wrong} passed={right}");
}
fn h_event_timerrelative_fires_on_pump() {
    let (sh, _h) = setup();
    // oilcon002.lua Cleanup: Event.Create(Event.TimerRelative, {0.75}, cb, {arg})
    let (before, after): (bool, bool) = sh
        .eval(
            r#"_t = false
               Event.Create(Event.TimerRelative, {0.5}, function(x) _t = (x == 42) end, {42})
               Event.__pump(0.3); local before = _t     -- not yet
               Event.__pump(0.3); local after = _t       -- 0.6 >= 0.5 -> fires with arg 42
               return before, after"#,
        )
        .unwrap();
    assert!(!before && after, "timer fired wrong: before={before} after={after}");
}
fn h_event_delete_prevents_fire() {
    let (sh, _h) = setup();
    // moonpatrol.lua OnDeactivate: Event.Delete(e) then the event must not fire
    let fired: bool = sh
        .eval(
            r#"_d = false
               local e = Event.Create(Event.ScriptEvent, {"boom"}, function() _d = true end)
               e = Event.Delete(e)
               Event.Post("boom")
               return _d"#,
        )
        .unwrap();
    assert!(!fired, "deleted event still fired");
}
fn h_event_persistent_fires_twice() {
    let (sh, _h) = setup();
    let hits: i64 = sh
        .eval(
            r#"_n = 0
               Event.CreatePersistent(Event.ScriptEvent, {"tick"}, function() _n = _n + 1 end)
               Event.Post("tick"); Event.Post("tick")
               return _n"#,
        )
        .unwrap();
    assert_eq!(hits, 2, "persistent handler should fire on every Post");
}
fn h_event_create_oneshot_fires_once() {
    let (sh, _h) = setup();
    let hits: i64 = sh
        .eval(
            r#"_m = 0
               Event.Create(Event.ScriptEvent, {"once"}, function() _m = _m + 1 end)
               Event.Post("once"); Event.Post("once")
               return _m"#,
        )
        .unwrap();
    assert_eq!(hits, 1, "one-shot Create handler should fire exactly once");
}

// --- Event.Button (the pad bits of each tick: `0x5F5B00` test, `0x5F5D50` fire) ---
#[test]
fn button_press_fires_once_with_the_slot_and_the_name() {
    let (sh, h) = setup();
    sh.exec(
        r#"_n = 0; _got = "none"
           Event.Create(Event.Button, {Player.GetLocalPlayer(), "selection", "press"}, function(slot, name, act) _n = _n + 1; _got = slot .. "|" .. name .. "|" .. act end)"#,
        "@button",
    )
    .unwrap();
    h.borrow_mut().set_pad_bits(1 << 6, 1 << 6, 0);
    let r: String = sh.eval(r#"Event.__pump(0.1); Event.__pump(0.1); return _n .. "/" .. _got"#).unwrap();
    assert_eq!(r, "1/0|selection|press", "a one-shot press fires on the tick its bit is set; slot, name, action");
}
#[test]
fn button_held_answers_the_held_bit_only() {
    let (sh, h) = setup();
    sh.exec(r#"_n = 0; Event.CreatePersistent(Event.Button, {Player.GetLocalPlayer(), "selection", "held"}, function() _n = _n + 1 end)"#, "@button").unwrap();
    h.borrow_mut().set_pad_bits(1 << 6, 0, 0);
    sh.exec("Event.__pump(0.1)", "@button").unwrap();
    let before: i64 = sh.eval("return _n").unwrap();
    h.borrow_mut().set_pad_bits(0, 1 << 6, 0);
    sh.exec("Event.__pump(0.1)", "@button").unwrap();
    let after: i64 = sh.eval("return _n").unwrap();
    assert_eq!((before, after), (0, 1), "a press bit alone does not satisfy held");
}
#[test]
fn button_drive_is_bit_six_and_rtrigger_pushes_two_names() {
    let (sh, h) = setup();
    sh.exec(
        r#"_got = ""
           Event.CreatePersistent(Event.Button, {Player.GetLocalPlayer(), "drive", "press"}, function(slot, name, act) _got = _got .. slot .. "|" .. name .. "|" .. act .. ";" end)
           Event.CreatePersistent(Event.Button, {Player.GetLocalPlayer(), "rtrigger", "press"}, function(slot, a, b, c) _got = _got .. slot .. "|" .. a .. "|" .. b .. "|" .. c .. ";" end)"#,
        "@button",
    )
    .unwrap();
    h.borrow_mut().set_pad_bits((1 << 6) | (1 << 20), 0, 0);
    sh.exec("Event.__pump(0.1)", "@button").unwrap();
    let r: String = sh.eval("return _got").unwrap();
    assert_eq!(r, "0|rtrigger|lbutton|press;0|drive|press;", "newest handler first; drive tests bit 6; rtrigger pushes lbutton after it");
}
#[test]
fn button_start_is_asked_through_the_secondary_input_flag() {
    let (sh, h) = setup();
    sh.exec(
        r#"_got = ""
           Player.SetInputEnabled(Player.GetLocalPlayer(), false, true)
           Event.CreatePersistent(Event.Button, {Player.GetLocalPlayer(), "selection", "press"}, function(slot, name) _got = _got .. name .. ";" end)
           Event.CreatePersistent(Event.Button, {Player.GetLocalPlayer(), "start", "press"}, function(slot, name) _got = _got .. name .. ";" end)"#,
        "@button",
    )
    .unwrap();
    h.borrow_mut().set_pad_bits((1 << 6) | (1 << 23), 0, 0);
    sh.exec("Event.__pump(0.1)", "@button").unwrap();
    let r: String = sh.eval("return _got").unwrap();
    assert_eq!(r, "start;", "primary input off: only start, asked through the secondary flag, answers");
}
#[test]
fn button_rejects_an_unknown_name_and_a_non_player_never_fires() {
    let (sh, h) = setup();
    let unknown: bool = sh.eval(r#"return Event.Create(Event.Button, {Player.GetLocalPlayer(), "nope", "press"}, function() end) == nil"#).unwrap();
    sh.exec(
        r#"_n = 0; Event.CreatePersistent(Event.Button, {Player.GetLocalCharacter(), "action", "press"}, function() _n = _n + 1 end)"#,
        "@button",
    )
    .unwrap();
    h.borrow_mut().set_pad_bits(1 << 5, 1 << 5, 0);
    sh.exec("Event.__pump(0.1)", "@button").unwrap();
    let n: i64 = sh.eval("return _n").unwrap();
    assert_eq!((unknown, n), (true, 0), "an unknown name is nil; a subject that holds no slot never answers");
}

// --- Event.ObjectHealth (hero.lua CreateDropEvent: CreatePersistent {uGuid, "<", health}, HealthDropped) ---
#[test]
fn objecthealth_persistent_fires_every_tick_while_it_holds() {
    let (sh, _h) = setup();
    let r: String = sh
        .eval(
            r#"_hits = 0; _args = "none"
               local g = Player.GetLocalCharacter()
               Object.SetHealth(g, 40)
               Event.CreatePersistent(Event.ObjectHealth, {g, "<", 50}, function(tag, hp, op) _hits = _hits + 1; _args = tag .. "|" .. hp .. "|" .. op end, {"x"})
               Event.__pump(0.1); Event.__pump(0.1); Event.__pump(0.1)
               return _hits .. "/" .. _args"#,
        )
        .unwrap();
    assert_eq!(r, "3/x|40|<", "fires on each tick; the callback gets its cbargs, then (health, op)");
}
#[test]
fn objecthealth_create_fires_once_then_is_removed() {
    let (sh, _h) = setup();
    let hits: i64 = sh
        .eval(
            r#"_n = 0
               local g = Player.GetLocalCharacter()
               Object.SetHealth(g, 40)
               Event.Create(Event.ObjectHealth, {g, "<", 50}, function() _n = _n + 1 end)
               Event.__pump(0.1); Event.__pump(0.1)
               return _n"#,
        )
        .unwrap();
    assert_eq!(hits, 1, "a one-shot registration fires once");
}
#[test]
fn objecthealth_waits_for_its_comparison_and_reports_its_op() {
    let (sh, _h) = setup();
    let r: String = sh
        .eval(
            r#"_n = 0; _op = "none"
               local g = Player.GetLocalCharacter()
               Object.SetHealth(g, 40)
               Event.CreatePersistent(Event.ObjectHealth, {g, ">", 50}, function(hp, op) _n = _n + 1; _op = op end)
               Event.__pump(0.1)
               local before = _n
               Object.SetHealth(g, 60)
               Event.__pump(0.1)
               return before .. "|" .. _n .. "|" .. _op"#,
        )
        .unwrap();
    assert_eq!(r, "0|1|>", "40 > 50 fails, 60 > 50 holds");
}
#[test]
fn objecthealth_each_op_compares_as_the_exe_and_reports_its_flags() {
    // (op string, health, fires, the op the callback gets). Threshold is 50 throughout.
    let rows = [
        ("=", 50, true, "="),
        ("!=", 50, true, "="),
        ("<", 50, false, "<"),
        ("<=", 50, true, "<="),
        (">", 50, false, ">"),
        (">=", 50, true, ">="),
        ("", 40, true, ""),
        ("", 60, false, ""),
    ];
    for (op, health, fires, reported) in rows {
        let (sh, _h) = setup();
        let code = format!(
            r#"_n = 0; _got = "none"
               local g = Player.GetLocalCharacter()
               Object.SetHealth(g, {health})
               Event.Create(Event.ObjectHealth, {{g, "{op}", 50}}, function(hp, o) _n = _n + 1; _got = o end)
               Event.__pump(0.1)
               return _n, _got"#
        );
        let (n, got): (i64, String) = sh.eval(&code).unwrap();
        let want = if fires { (1, reported.to_string()) } else { (0, "none".to_string()) };
        assert_eq!((n, got), want, "op {op:?} at health {health}");
    }
}
/// Runs `lua` with the hero's RuntimeNodeHealth row set to `parts` (name, health); returns the script's string.
fn node_health_run(parts: &[(&str, f32)], lua: &str) -> String {
    let (sh, h) = setup();
    if !parts.is_empty() {
        let row = parts.iter().map(|(n, hp)| (mercs2_formats::hash::pandemic_hash_m2(n), *hp)).collect();
        let hero = *h.borrow().objs.keys().next().expect("the booted host holds the hero");
        h.borrow_mut().parts.insert(hero, row);
    }
    sh.eval(lua).unwrap()
}
#[test]
fn report_get_infractions_answers_each_key_as_a_pair_and_nil_without_a_record() {
    // `0x5E0720`/`0x59F470`: each key holds `{[1] = count word, [2] = sum word}`; the shipped `FinishedReporting`
    // (`mrxfactionmanager.lua:1206-1224`) weights `[2]` (and `SpecialEvent[1]*[2]`). No record: no value.
    let (sh, h) = setup();
    let hero = *h.borrow().objs.keys().next().expect("the hero");
    let keys = ["DamagePerson", "DestroyPerson", "DamageObject", "DestroyObject", "Hijack", "Trespassing", "SpecialEvent"];
    let rec = keys.iter().enumerate().map(|(i, k)| (*k, [3.0, if i == 1 { 2.0 } else { 0.0 }])).collect();
    let none: bool = sh.eval("return Report.GetInfractions(Player.GetLocalCharacter()) == nil").unwrap();
    assert!(none, "no record: no value");
    h.borrow_mut().reporter_records.insert(hero, rec);
    let weighted: f64 = sh
        .eval(
            r#"local t = Report.GetInfractions(Player.GetLocalCharacter())
               local n = 0
               for item, pair in pairs(t) do n = n + 1 end
               return n * 1000 + t.DestroyPerson[2] * 50 + t.SpecialEvent[1] * t.SpecialEvent[2] + t.DamagePerson[1]"#,
        )
        .unwrap();
    assert_eq!(weighted, 7000.0 + 100.0 + 0.0 + 3.0);
}
#[test]
fn objecthealth_node_form_reads_that_nodes_health() {
    // `0x5F12D0`: a named node answers its entry's u16 at `+6` (`0x435140`); the comparator is the registration's.
    // friendlygate.lua:73-83: `{gate, "piece1a_propattach00", "<", 1}` fires when that piece's health is below 1.
    let lua = r#"_a = 0; _b = 0; _arg = "none"
        local g = Player.GetLocalCharacter()
        Event.CreatePersistent(Event.ObjectHealth, {g, "piece1a_propattach00", "<", 1}, function(h, hp, op) _a = _a + 1; _arg = hp .. op end, {g})
        Event.CreatePersistent(Event.ObjectHealth, {g, "piece1a_propattach01", "<", 1}, function() _b = _b + 1 end, {g})
        Event.__pump(0.1)
        return _a .. "/" .. _b .. "/" .. _arg"#;
    let r = node_health_run(&[("piece1a_propattach00", 0.0), ("piece1a_propattach01", 80.0)], lua);
    assert_eq!(r, "1/0/0<", "only the node below 1 fires, and the fire pushes that node's health");
}
#[test]
fn objecthealth_node_form_ignores_the_whole_object_health_when_the_object_has_a_row() {
    // The hero is at 100 (above 50); the node is at 10: the node form tests the node, not the object (`0x5F12D0`).
    let lua = r#"_n = 0
        local g = Player.GetLocalCharacter()
        Event.CreatePersistent(Event.ObjectHealth, {g, "wall", "<", 50}, function() _n = _n + 1 end)
        Event.__pump(0.1)
        return tostring(_n)"#;
    assert_eq!(node_health_run(&[("wall", 10.0)], lua), "1");
}
#[test]
fn objecthealth_a_node_the_object_does_not_declare_is_rejected() {
    // `0x5F1530` (`0x5F1618`-`0x5F1650`): `0x649440(guid, node)` finds no NodeHealth entry for "nothere": "Nodehealth not
    // found" (`0xBBAFBC`), the parse is false and Create returns nil.
    let lua = r#"local g = Player.GetLocalCharacter()
        return tostring(Event.Create(Event.ObjectHealth, {g, "nothere", "<", 50}, function() end) == nil)"#;
    assert_eq!(node_health_run(&[("wall", 10.0)], lua), "true");
}
#[test]
fn objecthealth_star_node_fires_on_the_first_entry_the_comparator_passes() {
    // mrxhqmanager.lua:102-107: `{hq, "*", "<=", 1}`. `0x5F12D0` walks the entries in order and answers the first that passes.
    let lua = r#"_n = 0; _hp = "none"
        local g = Player.GetLocalCharacter()
        Event.CreatePersistent(Event.ObjectHealth, {g, "*", "<=", 1}, function(hp, op) _n = _n + 1; _hp = hp .. op end)
        Event.__pump(0.1)
        return _n .. "/" .. _hp"#;
    assert_eq!(node_health_run(&[("a", 50.0), ("b", 1.0), ("c", 0.0)], lua), "1/1<=", "the first passing entry, b, is the value pushed");
    assert_eq!(node_health_run(&[("a", 50.0), ("b", 20.0)], lua), "0/none", "no entry passes: false");
}
#[test]
fn objecthealth_star_node_wildcard_is_the_hash_of_star() {
    assert_eq!(mercs2_formats::hash::pandemic_hash_m2("*"), 0x27DE_7135);
}
#[test]
fn objecthealth_node_on_an_object_with_an_empty_row_reads_false() {
    // `0x5F12D0`: an object with health has a RuntimeNodeHealth row (`0x4CFED0`), here with no entries; `*` walks no
    // entry and answers 0, so the test is false whatever the object's own health (40, below 50). The parse does not
    // look for NodeHealth rows for `*` (`0x5F1618`).
    let lua = r#"_n = 0
        local g = Player.GetLocalCharacter()
        Object.SetHealth(g, 40)
        Event.CreatePersistent(Event.ObjectHealth, {g, "*", "<", 50}, function() _n = _n + 1 end)
        Event.__pump(0.1)
        return tostring(_n)"#;
    assert_eq!(node_health_run(&[], lua), "0");
}
#[test]
fn objecthealth_named_node_without_node_health_rows_is_rejected() {
    // `0x5F1530` (`0x5F1618`-`0x5F1650`): "Nodehealth not found", the parse is false, Create returns nil.
    let lua = r#"local g = Player.GetLocalCharacter()
        return tostring(Event.Create(Event.ObjectHealth, {g, "wall", "<", 50}, function() end) == nil)"#;
    assert_eq!(node_health_run(&[], lua), "true");
}
#[test]
fn objecthealth_rejected_arguments_return_nil() {
    let (sh, _h) = setup();
    let (no_subject, no_threshold, nil_threshold): (bool, bool, bool) = sh
        .eval(
            r#"local g = Player.GetLocalCharacter()
               return Event.Create(Event.ObjectHealth, {nil, "<", 50}, function() end) == nil,
                      Event.Create(Event.ObjectHealth, {g, "<"}, function() end) == nil,
                      Event.Create(Event.ObjectHealth, {g, "<", nil}, function() end) == nil"#,
        )
        .unwrap();
    assert!(no_subject && no_threshold && nil_threshold, "{no_subject} {no_threshold} {nil_threshold}");
}
#[test]
fn objecthealth_roster_sentinel_is_registered_and_never_answered() {
    let (sh, _h) = setup();
    // The hero is at 100: a `>` 50 on the sentinel would fire if the walk ran against the hero by accident.
    let hits: i64 = sh
        .eval(
            r#"_n = 0
               Event.CreatePersistent(Event.ObjectHealth, {Player.GetAnyCharacter(), ">", 50}, function() _n = _n + 1 end)
               Event.__pump(0.1)
               return _n"#,
        )
        .unwrap();
    assert_eq!(hits, 0, "the roster walk is not ported, so the sentinel is never answered");
}
#[test]
fn objecthealth_guid_without_a_health_record_is_rejected() {
    // The exe's parse looks the subject up before it reads anything: no record, "Invalid object", Create returns nil.
    let (sh, _h) = setup();
    let rejected: bool = sh
        .eval(
            r#"return Event.Create(Event.ObjectHealth, {12345, "<", 50}, function() end) == nil
                  and Event.CreatePersistent(Event.ObjectHealth, {12345, ">", 50}, function() end) == nil"#,
        )
        .unwrap();
    assert!(rejected, "a guid with no record is rejected by the parse");
}
#[test]
fn objecthealthlessthan_a_guid_without_a_live_record_registers_and_bad_arguments_answer_nil() {
    // `0x5F1410` refuses on the authored `Health` row, which the host cannot be asked about: a guid without a live record is
    // registered. The argument refusals (`0x5F1443`, `0x5F145A`) answer nil.
    use mercs2_luac::rt::{LightUserData, Value};
    let (sh, _h) = setup();
    sh.lua().globals().set("uUnrealized", Value::LightUserData(LightUserData(0x3039usize as *mut std::ffi::c_void))).unwrap();
    let (registered, not_a_handle, no_threshold): (bool, bool, bool) = sh
        .eval(
            r#"return Event.Create(Event.ObjectHealthLessThan, {uUnrealized, 50}, function() end) ~= nil,
                      Event.Create(Event.ObjectHealthLessThan, {12345, 50}, function() end) == nil,
                      Event.Create(Event.ObjectHealthLessThan, {uUnrealized}, function() end) == nil"#,
        )
        .unwrap();
    assert!(registered && not_a_handle && no_threshold, "{registered} {not_a_handle} {no_threshold}");
}
#[test]
fn objecthealth_stops_when_its_object_loses_its_record() {
    // The exe's read fails for a guid whose record is gone, so the test is false: no fire after the object is removed.
    let (sh, _h) = setup();
    let r: String = sh
        .eval(
            r#"_n = 0
               local g = Player.GetLocalCharacter()
               Event.CreatePersistent(Event.ObjectHealth, {g, ">", 50}, function() _n = _n + 1 end)
               Event.__pump(0.1)
               local before = _n
               Object.Remove(g)
               Event.__pump(0.1)
               return before .. "|" .. _n"#,
        )
        .unwrap();
    assert_eq!(r, "1|1", "the hero (100 > 50) fires while it has a record and not after it is removed");
}

// --- Event.ObjectIsReady (parse 0x5F2670, test 0x5F2560): the Ai row picks the agent path, else the physics owner ---
/// Spawn an object and publish its guid to the script as the lightuserdata `G` (a number is not a guid to the VM).
fn ready_obj(sh: &ScriptHost, h: &Rc<RefCell<HarnessHost>>, name: &str) -> u64 {
    let g = h.borrow_mut().spawn_obj(name);
    sh.lua().globals().set("G", mercs2_script::Guid::from(g)).unwrap();
    g
}
fn ready_count(sh: &ScriptHost, create: &str) -> i64 {
    sh.eval(&format!("_n = 0\n{create}\nEvent.__pump(0.1)\nreturn _n")).unwrap()
}
#[test]
fn objectisready_person_waits_for_his_agent() {
    let (sh, h) = setup();
    let g = ready_obj(&sh, &h, "soldier");
    h.borrow_mut().ai_rows.insert(g);
    sh.eval::<()>("_n = 0; Event.CreatePersistent(Event.ObjectIsReady, {G}, function() _n = _n + 1 end)").unwrap();
    sh.eval::<()>("Event.__pump(0.1)").unwrap();
    assert_eq!(sh.eval::<i64>("return _n").unwrap(), 0, "an Ai row without a live agent is not ready");
    let key = u32::try_from(g).unwrap();
    h.borrow_mut().ai.records.push(mercs2_ai::StateRecord { flags: 0x101, guid: key, agent: Some(mercs2_ai::AgentHandle(0)) });
    sh.eval::<()>("Event.__pump(0.1)").unwrap();
    assert_eq!(sh.eval::<i64>("return _n").unwrap(), 1, "state 1 with an agent is ready");
}
#[test]
fn objectisready_agent_in_another_state_is_not_ready() {
    let (sh, h) = setup();
    let g = ready_obj(&sh, &h, "soldier");
    h.borrow_mut().ai_rows.insert(g);
    let key = u32::try_from(g).unwrap();
    h.borrow_mut().ai.records.push(mercs2_ai::StateRecord { flags: 0x102, guid: key, agent: Some(mercs2_ai::AgentHandle(0)) });
    let n = ready_count(&sh, "Event.Create(Event.ObjectIsReady, {G}, function() _n = _n + 1 end)");
    assert_eq!(n, 0, "state 2 (a lite agent) is not the full agent 0x6C8740 asks for");
}
#[test]
fn objectisready_object_waits_for_a_link_on_its_owner() {
    let (sh, h) = setup();
    let g = ready_obj(&sh, &h, "car");
    sh.eval::<()>("Event.CreatePersistent(Event.ObjectIsReady, {G}, function() _n = _n + 1 end); _n = 0").unwrap();
    h.borrow_mut().owner_links.insert(g, 0);
    sh.eval::<()>("Event.__pump(0.1)").unwrap();
    assert_eq!(sh.eval::<i64>("return _n").unwrap(), 0, "an owner with no link ([R+0x50] = 0) is not ready");
    h.borrow_mut().owner_links.insert(g, 1);
    sh.eval::<()>("Event.__pump(0.1)").unwrap();
    assert_eq!(sh.eval::<i64>("return _n").unwrap(), 1, "one link is ready");
}
#[test]
fn objectisready_without_an_owner_is_not_answered_and_logs_once() {
    let (sh, h) = setup();
    ready_obj(&sh, &h, "barrel");
    sh.eval::<()>("Event.CreatePersistent(Event.ObjectIsReady, {G}, function() _n = _n + 1 end); _n = 0").unwrap();
    sh.eval::<()>("Event.__pump(0.1); Event.__pump(0.1); Event.__pump(0.1)").unwrap();
    assert_eq!(sh.eval::<i64>("return _n").unwrap(), 0, "no owner: the ModelName container is not ported, so no answer");
}
#[test]
fn objectisready_the_flag_is_read_when_the_handler_is_created() {
    let (sh, h) = setup();
    let g = ready_obj(&sh, &h, "soldier");
    h.borrow_mut().owner_links.insert(g, 1);
    sh.eval::<()>("Event.CreatePersistent(Event.ObjectIsReady, {G}, function() _n = _n + 1 end); _n = 0").unwrap();
    h.borrow_mut().ai_rows.insert(g);
    sh.eval::<()>("Event.__pump(0.1)").unwrap();
    assert_eq!(sh.eval::<i64>("return _n").unwrap(), 1, "the Ai row seen after Create does not change the path the parse chose");
}
#[test]
fn objectisready_n_other_than_minus_one_is_not_answered() {
    let (sh, h) = setup();
    let g = ready_obj(&sh, &h, "car");
    h.borrow_mut().owner_links.insert(g, 1);
    let with_zero = ready_count(&sh, "Event.Create(Event.ObjectIsReady, {G, 0}, function() _n = _n + 1 end)");
    assert_eq!(with_zero, 0, "n = 0 is the model clause, not ported");
    let awake = ready_count(&sh, "Event.Create(Event.ObjectIsReady, {G, 'awake', 0}, function() _n = _n + 1 end)");
    assert_eq!(awake, 1, "an unreadable second argument is -1 (the shipped wifpmcinterior call)");
}
#[test]
fn objectisready_one_shot_fires_once_and_gets_only_its_own_arguments() {
    let (sh, h) = setup();
    let g = ready_obj(&sh, &h, "car");
    h.borrow_mut().owner_links.insert(g, 2);
    let r: String = sh
        .eval("_n = 0; _args = 'none'\nEvent.Create(Event.ObjectIsReady, {G}, function(...) _n = _n + 1; _args = select('#', ...) end, {'x'})\nEvent.__pump(0.1); Event.__pump(0.1)\nreturn _n .. '/' .. _args")
        .unwrap();
    assert_eq!(r, "1/1", "fires once with the cbargs only (0x9AB820 pushes none)");
}
#[test]
fn objectisready_guid_zero_is_registered_and_never_fires() {
    let (sh, _h) = setup();
    let r: String = sh
        .eval("_n = 0\nlocal e = Event.CreatePersistent(Event.ObjectIsReady, {0}, function() _n = _n + 1 end)\nEvent.__pump(0.1)\nreturn tostring(e ~= nil) .. '/' .. _n")
        .unwrap();
    assert_eq!(r, "true/0");
}

// --- Sys world-load handshake (mrxmissionflow Autosave; boot RequestGameState) ---
fn h_sys_requestgamestate_recorded() {
    let (sh, host) = setup();
    sh.exec(r#"Sys.RequestGameState("WaitForStreaming")"#, "@gs").unwrap();
    assert_eq!(host.borrow().game_states, vec!["WaitForStreaming".to_string()]);
}
fn h_sys_requestautosave() {
    let (sh, host) = setup();
    // mrxmissionflow Autosave(): Sys.RequestAutosave(inMission, lastMission, time, pct)
    sh.exec(r#"Sys.RequestAutosave(true, "none", 12.5, 42)"#, "@as").unwrap();
    assert_eq!(host.borrow().autosaves, 1);
}

// --- Vehicle seats (enemyblippable.lua: Vehicle.GetDriver; moonpatrol Enter/Exit) ---
fn h_vehicle_enter_getdriver_exit() {
    let (sh, _h) = setup();
    let (in_seat, empty): (bool, bool) = sh
        .eval(
            r#"local car = Pg.Spawn("car", 0,0,0, 0, false, true)
               local u = Player.GetAnyCharacter()
               Vehicle.Enter(car, u, "d")
               local a = (Vehicle.GetDriver(car) == u)
               Vehicle.Exit(u)
               local b = (Vehicle.GetDriver(car) == nil)
               return a, b"#,
        )
        .unwrap();
    assert!(in_seat && empty, "Enter/GetDriver/Exit failed: seated={in_seat} emptied={empty}");
}

// --- Audio (mrxguihudmessage / mission scripts: Sound.CueSound; music FSM) ---
fn h_sound_cuesound() {
    let (sh, host) = setup();
    // `Sound.CueSound(uEmitter, sCue)` — the emitter handle comes first and `0` is the "no emitter,
    // play 2D" form the UI cues use (`wifvzboundary.lua:87`, `mrxguiinterface.lua:367`).
    let ok: bool = sh.eval(r#"return Sound.CueSound(0, "ui_confirm") ~= nil"#).unwrap();
    assert!(ok, "CueSound must return a voice id, not nil");
    assert_eq!(host.borrow().cues, vec![(0, "ui_confirm".to_string())]);
    // `pmccon001.lua:496` `Sound.CueSound(Pg.GetGuidByName("PMC001_EntourageScorpion"), …)`: the
    // object's guid reaches the host as the cue's emitter.
    let guid: mercs2_script::Guid = sh
        .eval(
            r#"local u = Pg.Spawn("PmcHqInterior", 0,0,0, 0, false, true)
               Sound.CueSound(u, "exp_bust_thru_wall")
               return u"#,
        )
        .unwrap();
    assert!(guid.is_some());
    assert_eq!(host.borrow().cues[1], (guid.raw(), "exp_bust_thru_wall".to_string()));
}
fn h_sound_music_transition() {
    let (sh, _h) = setup();
    // mrxmusic.lua:_InitializeFreeplay pattern: Sound.AddMusicState("action", 0, 1, 0, 10, 0); Sound.TransitionMusic("action")
    let ok: bool = sh
        .eval(r#"Sound.AddMusicState("action", 0, 1, 0, 10, 0); return Sound.TransitionMusic("action")"#)
        .unwrap();
    assert!(ok);
}

// --- Object velocity + ObjectDeath condition feed ---
fn h_object_getvelocity() {
    let (sh, _h) = setup();
    let v: f32 = sh.eval("return Object.GetVelocity(Player.GetAnyCharacter())").unwrap();
    assert!((v - 3.5).abs() < 1e-4, "GetVelocity returned {v}");
}
fn h_object_death_fires_event() {
    let (sh, _h) = setup();
    // moonpatrol.lua OnDeath pattern: an ObjectDeath handler fires when the object is killed.
    let dead: bool = sh
        .eval(
            r#"_dead = false
               local u = Player.GetAnyCharacter()
               Event.Create(Event.ObjectDeath, {u}, function() _dead = true end)
               Object.Kill(u)
               return _dead"#,
        )
        .unwrap();
    assert!(dead, "ObjectDeath handler did not fire on Object.Kill");
}

// oilcon002.lua: Ai.SetRelation(GetGuidByName("VZ"), uHostage, -100) — now backed by the recovered
// relation matrix (mercs2_ai::RelationMatrix, [-100,100] directed) via the host seam.
fn h_ai_setrelation_roundtrips() {
    let (sh, _h) = setup();
    // Faction arguments are HANDLES, not indices. The corpus never passes a bare number here —
    // every call site is `Ai.SetRelation(Pg.GetGuidByName("VZ"), Pg.GetGuidByName("PMC"), …)`
    // (allcon001, oilcon002, pmccon001, pmccon018, autogunship, hero, …). This used to be spelled
    // `Ai.SetRelation(1, 2, -100)` and only worked through a transitional arm in `Guid` that read a
    // handle out of a number. That arm is gone: on the game's own VM `lua_Number` is f32, so a
    // number cannot carry a handle without aliasing a different object.
    let v: i64 = sh
        .eval(
            r#"local vz  = Pg.Spawn("FactionVZ",  0,0,0, 0, false, true)
               local pmc = Pg.Spawn("FactionPMC", 0,0,0, 0, false, true)
               Ai.SetRelation(vz, pmc, -100)
               return Ai.GetRelation(vz, pmc)"#,
        )
        .unwrap();
    assert_eq!(v, -100, "SetRelation must persist through the host relation matrix");
}
// Ai.Goal answers the goal's handle (0: this character has no agent), and nothing for a verb that is refused.
fn h_ai_goal_answers_a_number() {
    let (sh, _h) = setup();
    let given: i64 = sh.eval(r#"return Ai.Goal({AIGuid = Player.GetAnyCharacter(), Goal = "Attack", Priority = "hiPri"})"#).unwrap();
    assert_eq!(given, 0);
    let refused: bool = sh.eval(r#"return Ai.Goal(Player.GetAnyCharacter(), "Admire") == nil"#).unwrap();
    assert!(refused);
}

// --- RED (expected fail — the genuine work queue: proximity needs engine condition feeding) ---
fn h_red_event_proximity_fires() {
    let (sh, _h) = setup();
    // oilcon020.lua: Event.Create(Event.ObjectProximity, {char, guid, "<", 7, ...}, cb) — condition
    // kinds aren't fed by the engine yet, so this callback never fires. RED until wired.
    let fired: bool = sh
        .eval(
            r#"_p = false
               Event.Create(Event.ObjectProximity,
                 {Player.GetAnyCharacter(), Player.GetAnyCharacter(), "<", 7, false, false},
                 function() _p = true end)
               Event.__pump(1.0)
               return _p"#,
        )
        .unwrap();
    assert!(fired, "ObjectProximity condition not fed yet (expected RED)");
}

type HookFn = fn();
const HOOKS: &[(&str, HookFn)] = &[
    ("Player.SetCash/GetCash roundtrip", h_player_cash_roundtrip),
    ("Player.SetFuel/AddFuel/GetFuel", h_player_fuel_add),
    ("Player.GetAnyCharacter non-nil", h_player_any_character_nonnil),
    ("Player.GetSecondaryCharacter nil (SP)", h_player_secondary_is_nil_singleplayer),
    ("Object.IsAlive(player)", h_object_isalive_player),
    ("Object.Kill -> not IsAlive", h_object_kill_then_dead),
    ("Object.AddLabel/HasLabel/RemoveLabel", h_object_haslabel_add_remove),
    ("Object.GetHealth", h_object_gethealth),
    ("Object.SetInvincible(guid,bool,reason)", h_object_setinvincible_reason_arg),
    ("MrxUtil.SpawnActor recipe", h_spawnactor_recipe),
    ("Event.ScriptEvent fires on Post", h_event_scriptevent_fires),
    ("Event.ScriptEvent filter gates", h_event_scriptevent_filter_gates),
    ("Event.TimerRelative fires on pump", h_event_timerrelative_fires_on_pump),
    ("Event.Delete prevents fire", h_event_delete_prevents_fire),
    ("Event.CreatePersistent fires twice", h_event_persistent_fires_twice),
    ("Event.Create one-shot fires once", h_event_create_oneshot_fires_once),
    ("Sys.RequestGameState recorded", h_sys_requestgamestate_recorded),
    ("Sys.RequestAutosave", h_sys_requestautosave),
    ("Vehicle.Enter/GetDriver/Exit", h_vehicle_enter_getdriver_exit),
    ("Sound.CueSound -> voice", h_sound_cuesound),
    ("Sound.AddMusicState/TransitionMusic", h_sound_music_transition),
    ("Object.GetVelocity", h_object_getvelocity),
    ("Event.ObjectDeath fires on Kill", h_object_death_fires_event),
    ("Ai.SetRelation/GetRelation roundtrip", h_ai_setrelation_roundtrips),
    ("Ai.Goal answers a number", h_ai_goal_answers_a_number),
    // --- expected RED (the genuine queue: proximity needs engine condition feeding) ---
    ("RED Event.ObjectProximity fires", h_red_event_proximity_fires),
];

/// Minimum green hooks — the TDD floor. Bump this UP as more bindings land; it catches regressions
/// without demanding the RED queue pass. (23 green designed above; floor set just under.)
const EXPECTED_PASS_MIN: usize = 25;

#[test]
fn game_hook_catalog() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {})); // silence per-hook panic spam; we tally them
    let mut pass = 0usize;
    let mut red: Vec<&str> = Vec::new();
    for (name, f) in HOOKS {
        if catch_unwind(AssertUnwindSafe(*f)).is_ok() {
            pass += 1;
        } else {
            red.push(name);
        }
    }
    std::panic::set_hook(prev);

    // Machine-readable behavioral coverage next to the crate (sibling of binding_coverage.json).
    let red_json: Vec<String> = red.iter().map(|n| format!("\"{n}\"")).collect();
    let json = format!(
        "{{\n  \"schema\": \"mercs2_script.hook_coverage/1\",\n  \"note\": \"Behavioral TDD across the Lua<->engine seam: real corpus hook patterns run against the bindings + a HarnessHost. pass = green; red = the work queue. Regenerate: cargo test -p mercs2_script --test game_hooks.\",\n  \"total\": {},\n  \"pass\": {},\n  \"red\": {},\n  \"red_hooks\": [{}]\n}}\n",
        HOOKS.len(),
        pass,
        red.len(),
        red_json.join(", ")
    );
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("hook_coverage.json");
    std::fs::write(&out, &json).expect("write hook_coverage.json");

    eprintln!("[game-hooks] {pass}/{} pass — RED work queue: {red:#?}", HOOKS.len());
    assert!(
        pass >= EXPECTED_PASS_MIN,
        "game-hook green count regressed: {pass}/{} (floor {EXPECTED_PASS_MIN}); red={red:?}",
        HOOKS.len()
    );
}

/// `Player.SetScopeEnabled` (`0x005DFFA0` -> `0x006A21E0`): the boolean argument is `dl`. dl = 0 (false or nil) adds 1 to the
/// count at `+0x19C` (`0x006A21F2`, after the `[+0x1B8]->[+0x10] = 1` write of `0x006A21EE`, which has no counterpart and logs
/// `[unported]`); dl != 0 (true) subtracts 1 and clamps at 0 (`0x006A220D`..`0x006A2217`, `SETLE` / `SUB 1` / `AND`). An absent
/// or non-boolean argument answers one nil and changes nothing (`0x005E0027`). READ from the instructions, not run against the exe.
#[test]
fn scope_enable_count_clamps_at_zero() {
    let (sh, h) = setup();
    let count = |h: &Rc<RefCell<HarnessHost>>| h.borrow().player.borrow().roster.local().map(|p| p.scope_refcount).unwrap();
    sh.exec("Player.SetScopeEnabled(Player.GetLocalPlayer(), true)", "@scope").unwrap();
    assert_eq!(count(&h), 0, "true on a count of 0 stays at 0");
    sh.exec("Player.SetScopeEnabled(Player.GetLocalPlayer(), false)", "@scope").unwrap();
    assert_eq!(count(&h), 1, "false adds one");
    sh.exec("Player.SetScopeEnabled(Player.GetLocalPlayer(), false); Player.SetScopeEnabled(Player.GetLocalPlayer(), true)", "@scope").unwrap();
    assert_eq!(count(&h), 1);
    sh.exec("Player.SetScopeEnabled(Player.GetLocalPlayer(), true); Player.SetScopeEnabled(Player.GetLocalPlayer(), true)", "@scope").unwrap();
    assert_eq!(count(&h), 0);
    sh.exec("Player.SetScopeEnabled(Player.GetLocalPlayer(), nil)", "@scope").unwrap();
    assert_eq!(count(&h), 1, "nil reads as false");
    let n: i64 = sh.eval("return select('#', Player.SetScopeEnabled(Player.GetLocalPlayer()))").unwrap();
    assert_eq!(n, 1);
    let first_nil: bool = sh.eval("return Player.SetScopeEnabled(Player.GetLocalPlayer(), 1) == nil").unwrap();
    assert!(first_nil);
    assert_eq!(count(&h), 1, "an absent or non-boolean argument changes nothing");
    let ok: bool = sh.eval("return Player.SetScopeEnabled(Player.GetLocalPlayer(), true) == true").unwrap();
    assert!(ok);
}

/// The seventeen `_GuiInternal` getters (`0x005B51A0`, `0x005B5310`, `0x005B54B0`, `0x005B5750`, `0x005B5920`, `0x005B5AA0`,
/// `0x005B5CE0`, `0x005B5FE0`, `0x005B7300`, `0x005B75C0`, `0x005B7EC0`, `0x005B8170`, `0x005B8240`, `0x005B8310`,
/// `0x005B86D0`, `0x005BA930`, `0x005BC570`) answer exactly one nil for an absent or unknown id (`0x0085D5D0`, `[top+4] = 0`),
/// and for a widget of the wrong type where the binder tests the type at `[w+0x10]` (`0x004B2A50`). READ from the
/// decompile and the instructions of each binder, not run against the exe.
#[test]
fn widget_getters_answer_one_nil_for_a_missing_widget_or_the_wrong_type() {
    let (sh, _h) = setup();
    let count = |call: &str| -> i64 { sh.eval(&format!("return select('#', {call})")).unwrap() };
    let first_is_nil = |call: &str| -> bool { sh.eval(&format!("return ({call}) == nil")).unwrap() };
    let all = [
        "GetWidgetVisible", "GetWidgetHighlightable", "GetWidgetIgnoresPause", "GetWidgetSleep", "GetWidgetAnchoring",
        "GetWidgetLocation", "GetWidgetCorrectedLocation", "GetWidgetColor", "GetImageRotation", "GetImageTextureCoordinates",
        "GetTextText", "GetTextWrapping", "GetTextScale", "GetTextWidth", "GetTextHeight", "GetFlashPlaySpeed",
        "GetMovieCurrentFrameNumber", "GetTextJustification",
    ];
    for name in all {
        for arg in ["99999", "", "-1"] {
            let call = format!("_GuiInternal.{name}({arg})");
            assert_eq!(count(&call), 1, "{call}: one value");
            assert!(first_is_nil(&call), "{call}: nil");
        }
    }
    // a Container is none of Image, Sprite, Text, Flash, Movie; the four type-free getters answer it
    let plain: i64 = sh.eval("return _GuiInternal.CreateWidget()").unwrap();
    for name in [
        "GetImageRotation", "GetImageTextureCoordinates", "GetTextText", "GetTextWrapping", "GetTextScale", "GetTextWidth",
        "GetTextHeight", "GetFlashPlaySpeed", "GetMovieCurrentFrameNumber", "GetTextJustification",
    ] {
        let call = format!("_GuiInternal.{name}({plain})");
        assert_eq!(count(&call), 1, "{call}: one value");
        assert!(first_is_nil(&call), "{call}: nil for a widget of the wrong type");
    }
    for name in ["GetWidgetVisible", "GetWidgetHighlightable", "GetWidgetIgnoresPause", "GetWidgetSleep"] {
        assert!(!first_is_nil(&format!("_GuiInternal.{name}({plain})")), "{name} answers a live widget of any type");
    }
    assert_eq!(count(&format!("_GuiInternal.GetWidgetAnchoring({plain})")), 2);
    assert_eq!(count(&format!("_GuiInternal.GetWidgetLocation({plain})")), 4);
    assert_eq!(count(&format!("_GuiInternal.GetWidgetColor({plain})")), 4);
    // each kind answers its own getters; an Image also answers the rotation, a Text widget the text ones
    let image: i64 = sh.eval("return _GuiInternal.CreateImageWidget()").unwrap();
    assert_eq!(count(&format!("_GuiInternal.GetImageTextureCoordinates({image})")), 4);
    assert!(!first_is_nil(&format!("_GuiInternal.GetImageRotation({image})")));
    let sprite: i64 = sh.eval("return _GuiInternal.CreateSpriteWidget()").unwrap();
    assert!(!first_is_nil(&format!("_GuiInternal.GetImageRotation({sprite})")), "a Sprite is type 7: answered");
    assert!(first_is_nil(&format!("_GuiInternal.GetImageTextureCoordinates({sprite})")), "a Sprite is not an Image");
    let text: i64 = sh.eval("return _GuiInternal.CreateTextWidget()").unwrap();
    assert!(!first_is_nil(&format!("_GuiInternal.GetTextText({text})")));
    assert!(!first_is_nil(&format!("_GuiInternal.GetTextScale({text})")));
    assert!(first_is_nil(&format!("_GuiInternal.GetImageRotation({text})")));
    let flash: i64 = sh.eval("return _GuiInternal.CreateFlashWidget()").unwrap();
    assert!(!first_is_nil(&format!("_GuiInternal.GetFlashPlaySpeed({flash})")));
    let movie: i64 = sh.eval("return _GuiInternal.CreateMovieWidget()").unwrap();
    assert!(!first_is_nil(&format!("_GuiInternal.GetMovieCurrentFrameNumber({movie})")));
    sh.exec(&format!("_GuiInternal.SetTextJustification({text}, 'r')"), "@j").unwrap();
    let w: String = sh.eval(&format!("return _GuiInternal.GetTextJustification({text})")).unwrap();
    assert_eq!(w, "right");
}

/// `CorrectWidgetForResolution` (`0x005B6D70`), `SetMinimapRadius` (`0x005B9600`), `SetImagePieSliceRender` (`0x005B7B60`)
/// and `SetFlashSwfFile` (`0x005BA720`) answer one nil on their failure paths (absent id, wrong widget type, a number that
/// is not read) and nothing on success; a non-number radius raises nothing. `SetFlashSwfFile` on a widget that is not
/// a Flash one changes nothing and queues no request. READ from the decompiles, not run against the exe.
#[test]
fn widget_setters_answer_one_nil_on_their_failure_paths() {
    let (sh, h) = setup();
    let slot = mercs2_ui::ViewportSlot { left: 0, top: 0, right: 1600, bottom: 900 };
    h.borrow_mut().hud.set_viewports(mercs2_ui::ViewportTable { slots: vec![slot, slot], primary: 0, aspect: 1.0, layout: 1 }).unwrap();
    let count = |call: &str| -> i64 { sh.eval(&format!("return select('#', {call})")).unwrap() };
    for call in [
        "_GuiInternal.CorrectWidgetForResolution(99999)",
        "_GuiInternal.CorrectWidgetForResolution()",
        "_GuiInternal.SetMinimapRadius(99999, 5)",
        "_GuiInternal.SetImagePieSliceRender(99999, 1, 2)",
        "_GuiInternal.SetFlashSwfFile(99999, 'a.swf')",
    ] {
        assert_eq!(count(call), 1, "{call}");
        assert!(sh.eval::<bool>(&format!("return ({call}) == nil")).unwrap(), "{call}: nil");
    }
    let image: i64 = sh.eval("return _GuiInternal.CreateImageWidget()").unwrap();
    assert_eq!(count(&format!("_GuiInternal.SetImagePieSliceRender({image}, 10, 'x')")), 1, "a number that is not read");
    assert_eq!(count(&format!("_GuiInternal.SetImagePieSliceRender({image}, 10, 20)")), 0, "a store answers nothing");
    let plain: i64 = sh.eval("return _GuiInternal.CreateWidget()").unwrap();
    assert_eq!(count(&format!("_GuiInternal.SetImagePieSliceRender({plain}, 10, 20)")), 1, "not an Image");
    assert_eq!(count(&format!("_GuiInternal.SetMinimapRadius({plain}, 5)")), 1, "not a Minimap");
    assert_eq!(count(&format!("_GuiInternal.SetMinimapRadius({plain}, {{}})")), 1, "a table is not a number: no raise");
    assert_eq!(count(&format!("_GuiInternal.CorrectWidgetForResolution({plain})")), 0, "a found widget answers nothing");
    // a widget that is not Flash: one nil, no Open request, no swf stored
    h.borrow_mut().hud.take_flash_requests();
    assert_eq!(count(&format!("_GuiInternal.SetFlashSwfFile({plain}, 'a.swf', function() end)")), 1);
    assert_eq!(h.borrow_mut().hud.take_flash_requests().len(), 0, "no Open request for a non-Flash widget");
    let flash: i64 = sh.eval("return _GuiInternal.CreateFlashWidget()").unwrap();
    assert_eq!(count(&format!("_GuiInternal.SetFlashSwfFile({flash}, 'a.swf')")), 0);
    assert_eq!(h.borrow_mut().hud.take_flash_requests().len(), 1, "a Flash widget queues its Open");
}

/// `Player.SetVehicleDisguise` (`0x005E00B0`): no argument leaves the gate and answers one nil (`0x005E00D7..0x005E00ED`); a
/// boolean or nil stores it (`0x005E0100`) and answers true (`0x005E0112`); `GetVehicleDisguise` (`0x005E0130`) reads it.
/// READ from the instructions, not run against the exe.
#[test]
fn set_vehicle_disguise_without_an_argument_leaves_the_gate_and_answers_nil() {
    let (sh, _h) = setup();
    let n: i64 = sh.eval("return select('#', Player.SetVehicleDisguise())").unwrap();
    assert_eq!(n, 1);
    assert!(sh.eval::<bool>("return Player.SetVehicleDisguise() == nil").unwrap());
    assert!(!sh.eval::<bool>("return Player.GetVehicleDisguise()").unwrap(), "the gate was not turned on");
    assert!(sh.eval::<bool>("return Player.SetVehicleDisguise(true) == true").unwrap());
    assert!(sh.eval::<bool>("return Player.GetVehicleDisguise()").unwrap());
    assert!(sh.eval::<bool>("return Player.SetVehicleDisguise(false) == true").unwrap());
    assert!(!sh.eval::<bool>("return Player.GetVehicleDisguise()").unwrap());
    sh.exec("Player.SetVehicleDisguise(true)", "@gate").unwrap();
    assert!(sh.eval::<bool>("return Player.SetVehicleDisguise(nil) == true").unwrap(), "nil is read as false and stored");
    assert!(!sh.eval::<bool>("return Player.GetVehicleDisguise()").unwrap());
}

/// `Player.VehicleDisguise` (`0x005E02A0`) and `Player.GetVehicleDisguiseState` (`0x005E0470`): a Callback is required, bit 3
/// is set to AutoRemove (not toggled), the answer is true; `Remove` answers no value and clears only the callback; the
/// state is the gate and bit 1 (`0x006ABC30`), two values in the exe of which only the first is answered (the second
/// logs `[unported]`); an unresolved player answers no value. READ from the instructions, not run against the exe.
#[test]
fn vehicle_disguise_stores_the_callback_and_the_state_reads_the_gate_and_bit_one() {
    let (sh, h) = setup();
    let bit3 = |h: &Rc<RefCell<HarnessHost>>| h.borrow().player.borrow().roster.local().map(|p| p.disguise.flag_bit3).unwrap();
    sh.exec("uRider = Player.GetLocalCharacter()", "@rider").unwrap();
    let n: i64 = sh.eval("return select('#', Player.VehicleDisguise({Player = uRider}))").unwrap();
    assert_eq!(n, 0, "no Callback: no value");
    assert!(sh.eval::<bool>("return Player.VehicleDisguise({Player = uRider, Callback = function() end}) == true").unwrap());
    assert!(!bit3(&h), "the tutorial's Callback-only call leaves bit 3 at 0");
    assert!(sh.eval::<bool>("return Player.VehicleDisguise({Player = uRider, Callback = function() end, AutoRemove = true}) == true").unwrap());
    assert!(bit3(&h));
    assert!(sh.eval::<bool>("return Player.VehicleDisguise({Player = uRider, Callback = function() end}) == true").unwrap());
    assert!(!bit3(&h), "a set, not a toggle");
    sh.exec("Player.VehicleDisguise({Player = uRider, Callback = function() end, AutoRemove = true})", "@auto").unwrap();
    let n: i64 = sh.eval("return select('#', Player.VehicleDisguise({Player = uRider, Remove = true}))").unwrap();
    assert_eq!(n, 0, "Remove answers no value");
    assert!(bit3(&h), "Remove leaves bit 3");
    assert!(h.borrow().player.borrow().callbacks.bound_count() == 0, "Remove clears the stored callback");
    // the state: the gate and bit 1, never bit 3; the first of the exe's two values
    sh.exec("Player.SetVehicleDisguise(true)", "@gate").unwrap();
    assert!(!sh.eval::<bool>("return Player.GetVehicleDisguiseState({Player = uRider})").unwrap(), "bit 3 is not the state");
    h.borrow().player.borrow_mut().roster.get_mut(0).unwrap().disguise.flag_bit1 = true;
    assert!(sh.eval::<bool>("return Player.GetVehicleDisguiseState({Player = uRider})").unwrap());
    sh.exec("Player.SetVehicleDisguise(false)", "@gate").unwrap();
    assert!(!sh.eval::<bool>("return Player.GetVehicleDisguiseState({Player = uRider})").unwrap(), "the gate off");
    let n: i64 = sh.eval("return select('#', Player.GetVehicleDisguiseState({Player = 0x1234}))").unwrap();
    assert_eq!(n, 0, "a player that does not resolve answers no value");
}

/// The callback `Player.VehicleDisguise` stores is called by `0x006AC775` (`mercs2_player::disguise::notify_changed`):
/// only once the player has been disguised (`+0xA0`), with the character and the number 1 or 0, and AutoRemove makes it
/// one-shot (`0x005A06B0` releases the pair before the call). The callback below is the body of
/// `wiftutorialvehicledisguise.lua` `DisguiseChangedCallback` (lines 24-50) with the tutorial manager replaced by a counter,
/// so the popup (`ActivateTutorial`) is the call the test counts. READ from the instructions, not run against the exe.
#[test]
fn the_stored_disguise_callback_is_called_with_the_state_and_reaches_the_tutorial_popup() {
    let (sh, h) = setup();
    let shared: mercs2_script::SharedHost = h.clone();
    sh.exec(
        r#"uRider = Player.GetLocalCharacter()
           popups = 0
           nStateArg = nil
           uGuidArg = nil
           oSelf = {_bDoOnce = nil, ActivateTutorial = function(self, b) popups = popups + 1 return true end}
           function DisguiseChangedCallback(playerGuid, nDisguiseState, uFaction)
             uGuidArg = playerGuid
             nStateArg = nDisguiseState
             if not Player.GetVehicleDisguise() then return end
             local bDisguiseState = Player.GetVehicleDisguiseState({Player = uRider})
             local bUpdate = false
             if tostring(bDisguiseState) == "true" then bUpdate = true
             elseif tostring(bDisguiseState) == "false" then bUpdate = true end
             if not bUpdate then return end
             if not oSelf._bDoOnce then
               if oSelf:ActivateTutorial(true) then oSelf._bDoOnce = true end
             end
           end
           Player.VehicleDisguise({Player = uRider, Callback = DisguiseChangedCallback, AutoRemove = true})
           Player.SetVehicleDisguise(true)"#,
        "@disguise_cb",
    )
    .unwrap();
    let pump = |sh: &mercs2_script::ScriptHost| sh.pump_callbacks(&shared, 1.0 / 60.0).unwrap();
    let notify = |al: u8| {
        let hb = h.borrow();
        mercs2_player::disguise::notify_changed(&mut hb.player.borrow_mut(), 0, al);
    };
    // not disguised: the exe's `+0xA0` stays 0, nothing is called, whatever the byte in `al` (the gate byte)
    notify(1);
    pump(&sh);
    assert_eq!(sh.eval::<i64>("return popups").unwrap(), 0, "no call before the state is true");
    // disguised, but `al` = 0 (the gate byte off): nothing is called
    h.borrow().player.borrow_mut().roster.get_mut(0).unwrap().disguise.flag_bit1 = true;
    notify(0);
    pump(&sh);
    assert_eq!(sh.eval::<i64>("return popups").unwrap(), 0, "al = 0 gives no call");
    // disguised and `al` non-zero: called with (character, 1), the popup is reached
    notify(1);
    pump(&sh);
    assert_eq!(sh.eval::<i64>("return popups").unwrap(), 1, "the popup call is reached when the state is true");
    assert_eq!(sh.eval::<f64>("return nStateArg").unwrap(), 1.0, "the second argument is the number 1");
    assert!(sh.eval::<bool>("return uGuidArg == uRider").unwrap(), "the first argument is the character");
    // AutoRemove: the callback was released by that call
    notify(1);
    pump(&sh);
    assert_eq!(sh.eval::<i64>("return popups").unwrap(), 1, "AutoRemove makes the call one-shot");
}

/// What the ramp reads of a hero seated in a faction vehicle (`0x006AC740`, `0x005857E0`, `0x00537340`, `0x0058C5D0`,
/// `0x00588350`), as the engine's world answers it.
struct SeatedWorld {
    hero: u32,
    car: u32,
    faction: u32,
}

impl mercs2_player::disguise::DisguiseWorld for SeatedWorld {
    fn link_owner(&self, character: u32) -> u32 {
        if character == self.hero {
            self.car
        } else {
            0
        }
    }
    fn scale_row(&self, _: u32) -> Option<Option<[f32; 3]>> {
        Some(Some([30.0, 10.0, 40.0]))
    }
    fn riders(&self, _: u32) -> Option<Vec<u32>> {
        Some(vec![self.hero])
    }
    fn clear_alert_record(&self, _: u32) {}
    fn faction_root(&self, key: u32) -> Option<u32> {
        Some(if key == self.car { self.faction } else { 0 })
    }
}

/// The tutorial's popup is reached from the running ramp: the per-player system ticks a seated hero (no `notify_changed`
/// call by the test) and `ActivateTutorial` is called when bit 1 sets, not before, with the third argument the callback is
/// given. The shipped `wiftutorialvehicledisguise.lua` is not loaded: it `inherit`s `MrxTutorial` and `import`s
/// `MrxTutorialManager` and `MrxFactionManager`, and reads `Vehicle.GetFromRider`, none of which this bare harness has,
/// and the file lies outside this repository; the callback body (lines 25-35, 49-52) is embedded with the tutorial manager
/// replaced by a counter.
#[test]
fn the_running_ramp_reaches_the_tutorial_popup_when_bit1_sets() {
    let (sh, h) = setup();
    let shared: mercs2_script::SharedHost = h.clone();
    sh.exec(
        r#"uRider = Player.GetLocalCharacter()
           popups = 0
           uFactionArg = nil
           oSelf = {_bDoOnce = nil, ActivateTutorial = function(self, b) popups = popups + 1 return true end}
           function DisguiseChangedCallback(playerGuid, nDisguiseState, uFaction)
             uFactionArg = uFaction
             if not Player.GetVehicleDisguise() then return end
             local bDisguiseState = Player.GetVehicleDisguiseState({Player = uRider})
             local bUpdate = false
             if tostring(bDisguiseState) == "true" then bUpdate = true
             elseif tostring(bDisguiseState) == "false" then bUpdate = true end
             if not bUpdate then return end
             if not oSelf._bDoOnce then
               if oSelf:ActivateTutorial(true) then oSelf._bDoOnce = true end
             end
           end
           Player.VehicleDisguise({Player = uRider, Callback = DisguiseChangedCallback})
           Player.SetVehicleDisguise(true)"#,
        "@ramp_cb",
    )
    .unwrap();
    let hero = h.borrow().player.borrow().roster.get(0).unwrap().disguise.base as u32;
    let world = SeatedWorld { hero, car: 0x4004_9FBC, faction: 0x8000_8F19 };
    let mut set_at = None;
    for tick in 0..60 {
        mercs2_player::disguise::disguise_system(&mut h.borrow().player.borrow_mut(), &world, 0.5);
        sh.pump_callbacks(&shared, 0.5).unwrap();
        let popups = sh.eval::<i64>("return popups").unwrap();
        if set_at.is_none() && h.borrow().player.borrow().roster.get(0).unwrap().disguise.flag_bit1 {
            set_at = Some(tick);
            assert_eq!(popups, 1, "the popup is reached on the tick bit 1 sets");
            break;
        }
        assert_eq!(popups, 0, "no popup before bit 1 sets (tick {tick})");
    }
    assert!(set_at.is_some(), "the ramp reached the top");
    assert_eq!(sh.eval::<f64>("return uFactionArg").unwrap(), f64::from(0x8000_8F19u32 as i32 as f32), "the third argument is the root faction");
}
