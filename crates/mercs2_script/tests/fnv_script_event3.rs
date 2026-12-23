//! Job script_event3: the events that complete objectives, run with the shipped scripts in the port's own VM, and the
//! parse and test of `Event.ObjectInSeat` against the exe's own bytes (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`, run
//! with `mercs2_probe fn-vectors --image <mercs2_unpacked.exe> --dump <mid-mission dump>`).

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
        places: Places,
    }

    /// Where the objects are; an object with no entry has no transform and no physics owner.
    pub type Places = Rc<RefCell<std::collections::HashMap<u64, [f32; 3]>>>;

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
        /// The engine host's answer: the any-character sentinel in the set passes every player's character
        /// (`0x005F87F0`'s `0xF0000000` arm).
        fn object_filter_eval(&self, handle: u64, guid: u64) -> bool {
            self.filters.get(handle).is_some_and(|f| {
                let any_player = f.include.contains(&mercs2_player::roster::ANY_CHARACTER_SENTINEL)
                    && self.world.borrow().roster.by_character(guid).is_some();
                any_player || f.matches(guid, |_| false)
            })
        }
        fn object_filter_live(&self, handle: u64) -> bool {
            self.filters.get(handle).is_some()
        }
        fn object_filter_coop_player_guid(&self, handle: u64) -> Option<u64> {
            self.filters.get(handle).and_then(|f| f.coop_player_guid())
        }
        fn boundary_transform(&self, guid: u64) -> Option<[f32; 3]> {
            self.places.borrow().get(&guid).copied()
        }
        fn object_physics_owner_links(&self, guid: u64) -> Option<usize> {
            self.places.borrow().contains_key(&guid).then_some(1)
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
        let (sh, world, _) = placed_host();
        (sh, world)
    }

    /// [`host`] with the objects' places.
    pub fn placed_host() -> (ScriptHost, Rc<RefCell<PlayerWorld>>, Places) {
        let places = Places::default();
        let mut world = PlayerWorld::single_player(0x4000_1234);
        world.roster.get_mut(0).expect("player 0").character = HERO;
        let world = Rc::new(RefCell::new(world));
        let host: SharedHost = Rc::new(RefCell::new(Host {
            guids: Rc::default(),
            world: world.clone(),
            filters: ObjectFilterRegistry::new(),
            places: places.clone(),
        }));
        let roots = mercs2_script::corpus::roots();
        assert!(!roots.is_empty(), "{}", mercs2_script::corpus::skip_notice("fnv_script_event3"));
        let sh = ScriptHost::new(roots).expect("script host");
        sh.register_engine(host).expect("register engine");
        for (name, guid) in [("HERO", HERO), ("A", 0x4000_000A), ("B", 0x4000_000B), ("C", 0x4000_000C)] {
            name_guid(&sh, name, guid);
        }
        (sh, world, places)
    }

    /// Make the module `name` the global `M`.
    pub fn module(sh: &ScriptHost, name: &str) {
        let env = sh.load_module(name).expect("the shipped module loads");
        sh.lua().globals().set("M", env).expect("global");
    }
}

use mercs2_formats::fn_vectors::{End, Vectors};
use mercs2_script::bindings::event::{action_letter_mask, in_seat_action_passes, seat_letter_mask};
use support::{host, module, HERO};

/// Parse a vectors file and check it is for `function`, for the PC v1.0 image, and that every case returned.
fn vectors(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(
        v.header("image_sha256"),
        Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"),
        "vectors file was made on another image"
    );
    assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row of {function} must return");
    v
}

fn word(block: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
}

/// The masks the exe's calls of the seat test `0x5F1AE0` were given, from a row's recorded calls: a count, then each
/// call as its stub's index, a second word, and its argument words (stubs 0 and 1 and 3 take one word, stub 2 two).
fn seat_tests(calls: &[u8]) -> Vec<u32> {
    let count = word(calls, 0);
    assert!(count <= 8, "the test makes few calls");
    let (mut at, mut masks) = (4, Vec::new());
    for _ in 0..count {
        let stub = word(calls, at);
        if stub == 0 {
            masks.push(word(calls, at + 8) & 0xFF);
        }
        at += 8 + if stub == 2 { 8 } else { 4 };
    }
    assert_eq!(at, calls.len(), "the recorded calls' layout");
    masks
}

#[test]
fn fn_005f1b40_in_seat_parse_agrees_on_the_letter_masks() {
    let v = vectors(include_str!("fn_vectors/005f1b40.vec"), "0x005f1b40");
    let mut compared = 0;
    for case in &v.cases {
        let stack = &case.inputs[3];
        // The two words are compared where both are strings (tag 4) and the parse succeeded.
        if case.output_u32(0) & 0xFF != 1 || word(stack, 20) != 4 || word(stack, 28) != 4 {
            continue;
        }
        let record = &case.outputs[1];
        assert_eq!(record[0x28], seat_letter_mask(&case.inputs[4][0x10..]), "row {}: seat", case.index);
        assert_eq!(record[0x29], action_letter_mask(&case.inputs[5][0x10..]), "row {}: action", case.index);
        compared += 1;
    }
    assert!(compared >= 18, "{compared} rows");
}

#[test]
fn fn_005f1cc0_in_seat_test_agrees_on_the_action_and_the_seat() {
    let mut rows = [0, 0];
    for (text, in_mask) in [
        (include_str!("fn_vectors/005f1cc0.vec"), true),
        (include_str!("fn_vectors/005f1cc0_noseat.vec"), false),
    ] {
        let v = vectors(text, "0x005f1cc0");
        for case in &v.cases {
            let (rec, msg) = (&case.inputs[0], &case.inputs[2]);
            // The seat mask each seat test is asked with, one per seat the message has.
            let mut asked = Vec::new();
            let got = in_seat_action_passes(rec[0x29], word(msg, 0x0C), rec[0x35] != 0, |entered| {
                let present = word(msg, if entered { 0x18 } else { 0x1C }) != 0;
                if present {
                    asked.push(u32::from(rec[0x28]));
                }
                present && in_mask
            });
            assert_eq!(u32::from(got), case.output_u32(0) & 0xFF, "row {} (seat in mask: {in_mask})", case.index);
            assert_eq!(asked, seat_tests(&case.outputs[1]), "row {}: the seats tested", case.index);
            rows[usize::from(got)] += 1;
        }
    }
    assert!(rows[0] > 10 && rows[1] > 10, "{rows:?}");
}

/// `resident/mrxtaskobjectiveentervehicle.lua`: the shipped `_SetupEvents` registers `{uPlayer, uGuid, sSeat, "ei"}` with
/// `uPlayer` the default `Player.GetAnyCharacter()`, or, for `Player.GetAllCharacters()` (`pmccon003.lua:94`),
/// `{GetAnyCharacter(), uGuid, "a", "e"}`: the player's character taking the seat calls `_TargetEntered`, another
/// character does not.
#[test]
fn the_enter_vehicle_objective_takes_any_player_character_only() {
    for (user, seat) in [("Player.GetAnyCharacter()", "d"), ("Player.GetAllCharacters()", "p")] {
        let (sh, _) = host();
        module(&sh, "mrxtaskobjectiveentervehicle");
        sh.exec(
            &format!(
                r#"
                entered = {{}}
                M._TargetEntered = function(_, uChar, uVehicle) entered[#entered + 1] = {{ uChar, uVehicle }} end
                objective = setmetatable({{ _tTargets = {{ [A] = {{}} }} }}, {{ __index = M }})
                objective.GetConfig = function() return {{ uPlayer = {user} }} end
                objective:_SetupEvents(A)
                "#
            ),
            "setup",
        )
        .expect("the shipped _SetupEvents runs");
        let count = || sh.eval::<i64>("return #entered").expect("count");
        sh.fire_object_in_seat(0x4000_000C, 0x4000_000A, seat, "e").expect("fires");
        assert_eq!(count(), 0, "{user}: another character");
        sh.fire_object_in_seat(HERO, 0x4000_000B, seat, "e").expect("fires");
        assert_eq!(count(), 0, "{user}: another vehicle");
        sh.fire_object_in_seat(HERO, 0x4000_000A, seat, "x").expect("fires");
        assert_eq!(count(), 0, "{user}: a leave");
        sh.fire_object_in_seat(HERO, 0x4000_000A, seat, "e").expect("fires");
        sh.exec("assert(#entered == 1 and entered[1][1] == HERO and entered[1][2] == A)", "check").expect(user);
    }
}

/// The letters of the action and seat words, the occupant's strings, a filter as the vehicle (`mecjob.lua:144`) and what
/// the fire `0x5F1E10` hands the handler.
#[test]
fn in_seat_words_filters_and_arguments() {
    let (sh, _) = host();
    sh.exec(
        r#"
        hits = {}
        local function on(name) return function(...) hits[#hits + 1] = { name, ... } end end
        cars = ObjectFilter.Create()
        ObjectFilter.AddObject(cars, B)
        Event.CreatePersistent(Event.ObjectInSeat, { 0, cars, "a", "e" }, on("filter"))
        Event.CreatePersistent(Event.ObjectInSeat, { A, 0, "Gunner", "exit" }, on("exit"))
        Event.CreatePersistent(Event.ObjectInSeat, { A, 0, "pg", "xo" }, on("xo"))
        Event.CreatePersistent(Event.ObjectInSeat, { "Hero", 0, "a", "x" }, on("hero"))
        Event.CreatePersistent(Event.ObjectInSeat, { "Prisoner", 0, "Any", "Enter" }, on("prisoner"))
        "#,
        "register",
    )
    .expect("registers");
    // A nil is no value: the later ones move down and the action is missing, so nothing is registered. A table vehicle
    // is a filter of its guids.
    sh.exec(
        r#"
        assert(Event.Create(Event.ObjectInSeat, { 0, nil, "d", "e" }, function() end) == nil, "nil vehicle")
        assert(Event.Create(Event.ObjectInSeat, { nil, A, "d", "e" }, function() end) == nil, "nil occupant")
        Event.CreatePersistent(Event.ObjectInSeat, { 0, { A, nil }, "c", "e" }, function() hits[#hits + 1] = { "list" } end)
        "#,
        "holes",
    )
    .expect("holes");
    let take = |who: u64, vehicle: u64, seat: &str, action: &str| {
        sh.exec("hits = {}", "clear").expect("clear");
        sh.fire_object_in_seat(who, vehicle, seat, action).expect("fires");
        sh.eval::<String>("local n = {} for _, h in ipairs(hits) do n[#n + 1] = h[1] end return table.concat(n, ' ')")
            .expect("names")
    };
    assert_eq!(take(0x4000_000C, 0x4000_000A, "c", "e"), "list");
    assert_eq!(take(0x4000_000C, 0x4000_000C, "c", "e"), "", "not in the list");
    assert_eq!(take(0x4000_000C, 0x4000_000B, "d", "e"), "filter");
    assert_eq!(take(0x4000_000C, 0x4000_000A, "d", "e"), "", "the vehicle is not in the filter; no prisoner label");
    assert_eq!(take(0x4000_000A, 0x4000_000C, "g", "e"), "exit", "\"exit\" holds `e`");
    assert_eq!(take(0x4000_000A, 0x4000_000C, "g", "x"), "exit xo hero");
    assert_eq!(take(0x4000_000A, 0x4000_000C, "d", "x"), "hero", "the driver seat is neither gunner nor passenger");
    assert_eq!(take(0x4000_000A, 0x4000_000C, "p", "x"), "xo hero");
    sh.exec("hits = {}", "clear").expect("clear");
    sh.fire_object_in_seat(0x4000_000C, 0x4000_000B, "p", "e").expect("fires");
    sh.exec(
        r#"
        local h = hits[1]
        assert(#hits == 1 and h[2] == C and h[3] == B and h[4] == "passenger" and h[5] == nil and h[6] == "enter")
        "#,
        "check",
    )
    .expect("the pushed arguments");
}

// ===== Event.ObjectProximity =====

const A: u64 = 0x4000_000A;
const B: u64 = 0x4000_000B;
const C: u64 = 0x4000_000C;

/// Put `guid` at `x`, `z`.
fn place(places: &support::Places, guid: u64, x: f32, z: f32) {
    places.borrow_mut().insert(guid, [x, 0.0, z]);
}

/// Three polls; how many times the Lua global `n` rose in them.
fn polls(sh: &mercs2_script::ScriptHost, n: &str) -> i64 {
    let count = || sh.eval::<i64>(&format!("return {n}")).expect("a count");
    let before = count();
    for _ in 0..3 {
        sh.pump_events(0.1).expect("pumps");
    }
    count() - before
}

/// `resident/mrxtaskobjectivedeliver.lua`: the shipped `_TargetLeftDestination` and `_TargetAtDestination` hand an
/// object delivery back and forth with `{uGuid, vDestLoc, "<" / ">", fDist, ..}`: arriving calls once, staying calls
/// nothing, leaving calls once.
#[test]
fn a_delivery_arrives_and_leaves_once_each() {
    let (sh, _, places) = support::placed_host();
    place(&places, A, 0.0, 0.0);
    place(&places, B, 100.0, 0.0);
    module(&sh, "mrxtaskobjectivedeliver");
    sh.exec(
        r#"
        arrived, left = 0, 0
        local at, gone = M._TargetAtDestination, M._TargetLeftDestination
        M._TargetAtDestination = function(...) arrived = arrived + 1 return at(...) end
        M._TargetLeftDestination = function(...) left = left + 1 return gone(...) end
        objective = setmetatable({ _tTargets = { [B] = { tEvents = {} } } }, { __index = M })
        objective.GetConfig = function() return { vDestLoc = A, fDist = 5, bStop = false, bXZOnly = false } end
        objective._DeliveryCheck = function() end
        gone(objective, B)
        "#,
        "setup",
    )
    .expect("the shipped function registers");
    assert_eq!((polls(&sh, "arrived"), polls(&sh, "left")), (0, 0), "outside");
    place(&places, B, 3.0, 0.0);
    assert_eq!(polls(&sh, "arrived"), 1, "arriving");
    assert_eq!(polls(&sh, "left"), 0, "staying");
    place(&places, B, 6.0, 0.0);
    assert_eq!(polls(&sh, "left"), 1, "leaving");
    assert_eq!(polls(&sh, "arrived"), 0, "outside again");
}

/// `resident/mrxtaskobjectivedeliver.lua` `_PlayerDeliveryCreate`: reaching a place (`vDestLoc`, any character) calls
/// `_TargetDelivered` once, when the player gets within `fDist`; the height counts unless `bXZOnly`.
#[test]
fn reaching_a_place_completes_once() {
    for (flat, high_reaches) in [(false, false), (true, true)] {
        let (sh, _, places) = support::placed_host();
        place(&places, A, 0.0, 0.0);
        places.borrow_mut().insert(HERO, [0.0, 40.0, 0.0]);
        module(&sh, "mrxtaskobjectivedeliver");
        sh.exec(
            &format!(
                r#"
                delivered = 0
                M._TargetDelivered = function(_, uGuid) assert(uGuid == Player.GetAnyCharacter()) delivered = delivered + 1 end
                objective = setmetatable({{}}, {{ __index = M }})
                objective.GetConfig = function() return {{ vDestLoc = A, fDist = 5, bStop = true, bXZOnly = {flat} }} end
                objective.EnableDestinationBlip = function() end
                objective:_PlayerDeliveryCreate(Player.GetAnyCharacter())
                "#
            ),
            "setup",
        )
        .expect("the shipped function registers");
        assert_eq!(polls(&sh, "delivered"), i64::from(high_reaches), "40 m above, flat {flat}");
        place(&places, HERO, 3.0, 4.0);
        assert_eq!(polls(&sh, "delivered"), 0, "at the distance is not within, and a one-shot is gone");
        place(&places, HERO, 2.0, 2.0);
        assert_eq!(polls(&sh, "delivered"), i64::from(!high_reaches), "within, flat {flat}");
    }
}

/// Who, which way, and when: the players' path asks the current state at every test, a filter of objects remembers for
/// `>`, and what cannot be asked lists nothing.
#[test]
fn proximity_paths() {
    let (sh, world, places) = support::placed_host();
    let friend = 0x4000_0078;
    {
        let mut w = world.borrow_mut();
        w.roster.create(1, || 0x4000_1235);
        let p = w.roster.get_mut(1).expect("player 1");
        p.viewport = 1;
        p.character = friend;
    }
    place(&places, A, 0.0, 0.0);
    place(&places, B, 100.0, 0.0);
    place(&places, HERO, 1.0, 0.0);
    place(&places, friend, 100.0, 0.0);
    sh.exec(
        r#"
        any, all, far, gone, near, still, nowhere, list = 0, 0, 0, 0, 0, 0, 0, 0
        local function count(name) return function() _G[name] = _G[name] + 1 end end
        Event.CreatePersistent(Event.ObjectProximity, { Player.GetAnyCharacter(), A, "<=", 5 }, count("any"))
        Event.CreatePersistent(Event.ObjectProximity, { Player.GetAllCharacters(), A, "<", 5 }, count("all"))
        Event.CreatePersistent(Event.ObjectProximity, { Player.GetAllCharacters(), A, "> ", 500 }, count("far"))
        Event.CreatePersistent(Event.ObjectProximity, { B, A, ">", 5 }, count("gone"))
        Event.CreatePersistent(Event.ObjectProximity, { B, 0, 0, 1, "<", 5 }, function(t)
            assert(#t == 1 and t[1] == B)
            near = near + 1
        end)
        Event.CreatePersistent(Event.ObjectProximity, { B, A, "<", 5, true }, count("still"))
        Event.CreatePersistent(Event.ObjectProximity, { B, C, "<", 500 }, count("nowhere"))
        assert(Event.Create(Event.ObjectProximity, { B, "<", 5 }, count("any")) == nil, "no target")
        assert(Event.Create(Event.ObjectProximity, { B, Player.GetAnyCharacter(), "<", 5 }, count("any")) == nil, "a sentinel target")
        assert(Event.Create(Event.ObjectProximity, { B, A, "<" }, count("any")) == nil, "no distance")
        Event.CreatePersistent(Event.ObjectProximity, { Player.GetAllCharacters(), B, ">", 2 }, function(t) list = #t end)
        "#,
        "register",
    )
    .expect("registers");
    let all = |sh: &mercs2_script::ScriptHost| ["any", "all", "far", "gone", "near", "still", "nowhere"].map(|n| {
        sh.eval::<i64>(&format!("return {n}")).expect("a count")
    });
    // One player within 5 of A, one 100 off. B starts 100 away: `>` has never seen it within.
    assert_eq!((polls(&sh, "any"), all(&sh)), (3, [3, 0, 0, 0, 0, 0, 0]));
    assert_eq!(sh.eval::<i64>("return list").expect("list"), 0, "one of two is beyond 2 of B: not all");
    place(&places, friend, 0.0, 1.0);
    assert_eq!(polls(&sh, "all"), 3, "every joined player within");
    assert_eq!(sh.eval::<i64>("return list").expect("list"), 2, "both are beyond 2 of B");
    place(&places, B, 0.0, 1.0);
    assert_eq!(polls(&sh, "gone"), 0, "within");
    assert_eq!(polls(&sh, "near"), 3, "a `<` lists at every test");
    assert_eq!(polls(&sh, "still"), 0, "stationary cannot be asked");
    place(&places, B, 100.0, 0.0);
    assert_eq!(polls(&sh, "gone"), 1, "once, when it leaves");
    assert_eq!(polls(&sh, "nowhere"), 0, "the target has no transform");
    place(&places, C, 100.0, 0.0);
    assert_eq!(polls(&sh, "nowhere"), 3);
}

/// The objects' path: `<` is strictly within (`0x5F36DD`), an object at the distance has left for `>` (`0x5F334F`), and
/// `flat` leaves the height out of both loops.
#[test]
fn objects_are_measured_strictly_and_flat_drops_the_height() {
    let (sh, _, places) = support::placed_host();
    place(&places, A, 0.0, 0.0);
    place(&places, B, 3.0, 4.0);
    sh.exec(
        r#"
        near, flat, gone, flat_gone = 0, 0, 0, 0
        local function count(name) return function() _G[name] = _G[name] + 1 end end
        Event.CreatePersistent(Event.ObjectProximity, { B, A, "<", 5 }, count("near"))
        Event.CreatePersistent(Event.ObjectProximity, { B, A, "<", 6, false, true }, count("flat"))
        Event.CreatePersistent(Event.ObjectProximity, { B, A, ">", 6 }, count("gone"))
        Event.CreatePersistent(Event.ObjectProximity, { B, A, ">", 7, false, true }, count("flat_gone"))
        "#,
        "register",
    )
    .expect("registers");
    assert_eq!(polls(&sh, "near"), 0, "at the distance is not within");
    places.borrow_mut().insert(B, [3.0, 40.0, 4.0]);
    assert_eq!(polls(&sh, "flat"), 3, "40 m above, height left out");
    assert_eq!(polls(&sh, "near"), 0, "40 m above, height counted");
    place(&places, B, 1.0, 0.0);
    assert_eq!((polls(&sh, "gone"), polls(&sh, "flat_gone")), (0, 0), "within");
    places.borrow_mut().insert(B, [1.0, 40.0, 0.0]);
    assert_eq!(polls(&sh, "flat_gone"), 0, "40 m above has not left a flat distance");
    place(&places, B, 1.0, 0.0);
    polls(&sh, "gone");
    let before = sh.eval::<i64>("return gone").expect("count");
    place(&places, B, 0.0, 6.0);
    assert_eq!((polls(&sh, "gone"), before), (1, 2), "once for each climb before, once at exactly the distance");
}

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
