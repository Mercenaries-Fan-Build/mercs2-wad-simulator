//! Job script_event3: the events that complete objectives, run with the shipped scripts in the port's own VM.

mod support {
    use std::cell::RefCell;
    use std::rc::Rc;

    use mercs2_core::ObjectFilterRegistry;
    use mercs2_player::PlayerWorld;
    use mercs2_script::{EngineHost, ScriptHost, SharedHost};

    /// The character of the one player.
    pub const HERO: u64 = 0x4000_0077;

    /// A host over the port's own filter registry and a one-player world.
    pub struct Host {
        guids: Rc<RefCell<mercs2_core::GuidMap>>,
        pub world: Rc<RefCell<PlayerWorld>>,
        filters: ObjectFilterRegistry,
    }

    impl EngineHost for Host {
        fn player_world(&mut self) -> Option<std::cell::RefMut<'_, PlayerWorld>> {
            Some(self.world.borrow_mut())
        }
        fn player_world_ref(&self) -> Option<std::cell::Ref<'_, PlayerWorld>> {
            Some(self.world.borrow())
        }
        fn pg_spawn_from_camera(&mut self, _: &mercs2_script::CameraSpawnArgs) -> Result<u64, String> {
            Err("Pg.SpawnFromCamera: this host models no camera".to_string())
        }
        fn pg_find_point_from_camera(&mut self, _: &mercs2_script::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
            Err("Pg.FindPointFromCamera: this host models no camera".to_string())
        }
        fn log(&mut self, _source: &str, _msg: &str) {}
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
        fn object_hibernation_distance(&self, _guid: u64) -> f32 {
            -1.0
        }
        fn get_level_name(&self) -> String {
            "vz".into()
        }
        fn guid_by_name(&mut self, _name: &str) -> u64 {
            0
        }
        fn pg_spawn(&mut self, _spawn: &mercs2_script::SpawnArgs) -> Result<u64, String> {
            Ok(1)
        }
        fn object_set_name(&mut self, _guid: u64, _name: &str) {}
        fn object_set_position(&mut self, _guid: u64, _pos: [f32; 3]) {}
        fn object_set_yaw(&mut self, _guid: u64, _yaw: f32) {}
        fn teleport_hero(&mut self, _pos: [f32; 3]) {}

        fn object_filter_create(&mut self) -> u64 {
            self.filters.create()
        }
        fn object_filter_copy(&mut self, src: u64) -> u64 {
            self.filters.copy(src)
        }
        fn object_filter_set_expr(&mut self, handle: u64, expr: &str) {
            if let Some(f) = self.filters.get_mut(handle) {
                f.expr = expr.to_string();
            }
        }
        fn object_filter_add(&mut self, handle: u64, guid: u64, exclude: bool) {
            if let Some(f) = self.filters.get_mut(handle) {
                f.add(guid, exclude);
            }
        }
        fn object_filter_objects(&self, handle: u64) -> Vec<u64> {
            self.filters.get(handle).map(|f| f.include.clone()).unwrap_or_default()
        }
        fn object_filter_eval(&self, handle: u64, guid: u64) -> bool {
            self.filters.get(handle).is_some_and(|f| f.matches(guid, |_| false))
        }
        fn object_filter_live(&self, handle: u64) -> bool {
            self.filters.get(handle).is_some()
        }
        fn object_filter_gc(&mut self, handle: u64) {
            self.filters.remove(handle);
        }
    }

    /// Set the global `name` to the light userdata of `guid`.
    pub fn name_guid(sh: &ScriptHost, name: &str, guid: u64) {
        let value = mercs2_script::Guid::from(guid);
        let make = sh.lua().create_function(move |_, ()| Ok(value)).expect("function");
        sh.lua().globals().set("MAKE", make).expect("global");
        sh.exec(&format!("{name} = MAKE()"), "setup").expect("handle");
    }

    /// A script host over [`Host`] that reads the shipped scripts. `HERO` is the player's character, `A`, `B`, `C` plain
    /// objects.
    pub fn host() -> (ScriptHost, Rc<RefCell<PlayerWorld>>) {
        let mut world = PlayerWorld::single_player(0x4000_1234);
        world.roster.get_mut(0).expect("player 0").character = HERO;
        let world = Rc::new(RefCell::new(world));
        let host: SharedHost = Rc::new(RefCell::new(Host {
            guids: Rc::default(),
            world: world.clone(),
            filters: ObjectFilterRegistry::new(),
        }));
        let roots = mercs2_script::corpus::roots();
        assert!(!roots.is_empty(), "{}", mercs2_script::corpus::skip_notice("fnv_script_event3"));
        let sh = ScriptHost::new(roots).expect("script host");
        sh.register_engine(host).expect("register engine");
        for (name, guid) in [("HERO", HERO), ("A", 0x4000_000A), ("B", 0x4000_000B), ("C", 0x4000_000C)] {
            name_guid(&sh, name, guid);
        }
        (sh, world)
    }

    /// Make the module `name` the global `M`.
    pub fn module(sh: &ScriptHost, name: &str) {
        let env = sh.load_module(name).expect("the shipped module loads");
        sh.lua().globals().set("M", env).expect("global");
    }
}

use support::{host, module, HERO};

/// `resident/mrxtaskobjectiveaction.lua`: the shipped `Activated` registers `{0, self._uTgtObjFilter}`, and the fire
/// hands `_TargetActioned` the actioner and the object (`0x5F4800`), which takes that target out of the set.
#[test]
fn the_action_objective_counts_each_target_once() {
    let (sh, _) = host();
    module(&sh, "mrxtaskobjectiveaction");
    sh.exec(
        r#"
        M.MrxTaskObjective = { Activated = function() end }
        objective = setmetatable({ _tEvents = {}, _tTargets = {} }, { __index = M })
        objective._uTgtObjFilter = ObjectFilter.Create()
        ObjectFilter.AddObject(objective._uTgtObjFilter, A)
        ObjectFilter.AddObject(objective._uTgtObjFilter, B)
        objective.GetConfig = function() return {} end
        objective._RefreshTargetDisplay = function() end
        parts = {}
        objective.CompletePart = function(_, actioner, actionee) parts[#parts + 1] = { actioner, actionee } end
        objective:Activated()
        assert(objective._tEvents.uActionEvent, "the registration answers a handle")
        "#,
        "activate",
    )
    .expect("the shipped Activated runs");
    let fire = |guid: u64| sh.fire_context_action(HERO, guid).expect("fires");
    assert_eq!(fire(0x4000_000C), 0, "no target");
    assert_eq!(fire(0x4000_000A), 1);
    assert_eq!(fire(0x4000_000A), 0, "a counted target is out of the set");
    assert_eq!(fire(0x4000_000B), 1);
    sh.exec(
        r#"
        assert(#parts == 2, #parts)
        assert(parts[1][1] == HERO and parts[1][2] == A, "first fire")
        assert(parts[2][1] == HERO and parts[2][2] == B, "second fire")
        "#,
        "check",
    )
    .expect("the parts are the targets");
}
