//! A filter as the scripts see it: a full userdata whose metatable is `_OFMETATABLE`, so that the shipped method
//! calls run, while a GUID stays a light userdata with no metatable.
//!
//! The exe: `ObjectFilter.Create` (`0x005F6CF0` -> `0x02476530`) makes a userdata with `0x0085E100` and gives it the
//! global `_OFMETATABLE`; the readers (`0x0059FF50`) take a light or a full userdata. The shipped lines run here are
//! `mrxplayer.lua:726-745` (`IsInVehicle`) and `mrxharmstrike.lua:42-46`.

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_core::ObjectFilterRegistry;
use mercs2_script::{EngineHost, Guid, ScriptHost, SharedHost};

/// What the host was asked: the call, the filter handle, the object.
type Log = Rc<RefCell<Vec<(&'static str, u64, u64)>>>;

struct Host {
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
    filters: ObjectFilterRegistry,
    log: Log,
}

/// The objects: a helicopter, a tank, an APC that is also labelled a tank, and a person.
const HELI: u64 = 0x4000_0001;
const TANK: u64 = 0x4000_0002;
const APC: u64 = 0x4000_0003;
const PERSON: u64 = 0x4000_0004;

fn labelled(guid: u64, label: &str) -> bool {
    let labels: &[&str] = match guid {
        HELI => &["Helicopter", "Vehicle"],
        TANK => &["Tank", "Vehicle"],
        APC => &["Tank", "APC", "Vehicle"],
        _ => &["Human"],
    };
    labels.iter().any(|have| have.eq_ignore_ascii_case(label))
}

impl EngineHost for Host {
    fn pg_spawn_from_camera(&mut self, _: &mercs2_script::CameraSpawnArgs) -> Result<u64, String> {
        Err("this host models no camera".to_string())
    }
    fn pg_find_point_from_camera(&mut self, _: &mercs2_script::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
        Err("this host models no camera".to_string())
    }
    fn log(&mut self, _source: &str, _msg: &str) {}
    fn guids(&self) -> Rc<RefCell<mercs2_core::GuidMap>> {
        self.guids.clone()
    }
    fn object_activation_state(&self, _guid: u64) -> Option<u8> {
        None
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
        let handle = self.filters.create();
        self.log.borrow_mut().push(("create", handle, 0));
        handle
    }
    fn object_filter_copy(&mut self, src: u64) -> u64 {
        self.filters.copy(src)
    }
    fn object_filter_set_expr(&mut self, handle: u64, expr: &str) {
        self.log.borrow_mut().push(("set", handle, 0));
        if let Some(f) = self.filters.get_mut(handle) {
            f.expr = expr.to_string();
        }
    }
    fn object_filter_add(&mut self, handle: u64, guid: u64, exclude: bool) {
        self.log.borrow_mut().push(("add", handle, guid));
        if let Some(f) = self.filters.get_mut(handle) {
            f.add(guid, exclude);
        }
    }
    fn object_filter_eval(&self, handle: u64, guid: u64) -> bool {
        self.log.borrow_mut().push(("eval", handle, guid));
        self.filters.get(handle).is_some_and(|f| f.matches(guid, |label| labelled(guid, label)))
    }
    fn object_filter_live(&self, handle: u64) -> bool {
        self.filters.get(handle).is_some()
    }
    fn object_filter_gc(&mut self, handle: u64) {
        self.log.borrow_mut().push(("gc", handle, 0));
        self.filters.remove(handle);
    }
}

/// A script host over [`Host`], with `HELI`, `TANK`, `APC` and `PERSON` as GUIDs.
fn host() -> (ScriptHost, Log) {
    let log = Log::default();
    let host: SharedHost =
        Rc::new(RefCell::new(Host { guids: Rc::default(), filters: ObjectFilterRegistry::new(), log: log.clone() }));
    let sh = ScriptHost::bare().expect("bare host");
    sh.register_engine(host).expect("register engine");
    for (name, guid) in [("HELI", HELI), ("TANK", TANK), ("APC", APC), ("PERSON", PERSON)] {
        let make = sh.lua().create_function(move |_, ()| Ok(Guid::from(guid))).expect("function");
        sh.lua().globals().set("MAKE", make).expect("global");
        sh.exec(&format!("{name} = MAKE()"), "setup").expect("handle");
    }
    (sh, log)
}

fn check(sh: &ScriptHost, expr: &str) {
    let ok: bool = sh.eval(&format!("return {expr}")).unwrap_or_else(|e| panic!("{expr}: {e}"));
    assert!(ok, "{expr}");
}

/// The text of the error `src` raises.
fn error_of(sh: &ScriptHost, src: &str) -> String {
    sh.exec(src, "=t").expect_err(src).to_string()
}

#[test]
fn a_filter_is_a_userdata_with_the_ofmetatable() {
    let (sh, _) = host();
    sh.exec("f = ObjectFilter.Create() g = ObjectFilter.Create() c = ObjectFilter.Copy(f)", "t").unwrap();
    for expr in [
        "type(f) == 'userdata' and type(c) == 'userdata'",
        "getmetatable(f) == _OFMETATABLE and getmetatable(c) == _OFMETATABLE",
        "f == f and f ~= g and f ~= c",
        "string.find(tostring(f), '^userdata: ') == 1 and tostring(f) ~= tostring(g)",
        "f.SetFilter == ObjectFilter.SetFilter and f.Eval == ObjectFilter.Eval",
        "f.NoSuchThing == nil",
        "({ [f] = 1, [g] = 2 })[f] == 1",
        // Through Rust and back (a table read, then pushed again) it is the same userdata.
        "select(2, pcall(function(x) return x end, f)) == f",
    ] {
        check(&sh, expr);
    }
    assert!(error_of(&sh, "local x = f x.y = 1").contains("attempt to index local 'x' (a userdata value)"));
}

/// Two filters stored by a script, read into Rust and written back by Rust, are still themselves.
#[test]
fn a_filter_keeps_its_identity_through_rust() {
    let (sh, _) = host();
    sh.exec("f = ObjectFilter.Create() held = { f }", "t").unwrap();
    let held: mercs2_luac::rt::Table = sh.lua().globals().get("held").unwrap();
    let value: mercs2_luac::rt::Value = held.get(1.0f32).unwrap();
    sh.lua().globals().set("back", value).unwrap();
    check(&sh, "back == f and getmetatable(back) == _OFMETATABLE");
}

/// `mrxplayer.lua:726-745`, its own text, over two players riding `ride[1]` and `ride[2]`.
const IS_IN_VEHICLE: &str = r#"
local riding = {}
Player = { GetAllPlayers = function() return { 1, 2 } end, GetCharacter = function(i) return i end }
Vehicle = { GetFromRider = function(i) return riding[i] end }
function Ride(a, b) riding = { a, b } end

function IsInVehicle(sFilter)
  local tPlayers = Player.GetAllPlayers()
  local oFilter = ObjectFilter.Create()
  local iInVehicle = 0
  sFilter = sFilter or "Vehicle"
  oFilter:SetFilter(sFilter)
  for i, uPlayerGuid in pairs(tPlayers) do
    local uCharGuid = Player.GetCharacter(uPlayerGuid)
    local uVehicleGuid = Vehicle.GetFromRider(uCharGuid)
    if uVehicleGuid and oFilter:Eval(uVehicleGuid) then
      iInVehicle = iInVehicle + 1
    end
  end
  if 0 < iInVehicle then
    return iInVehicle
  else
    return false
  end
end
"#;

#[test]
fn shipped_is_in_vehicle_counts_the_riders() {
    let (sh, _) = host();
    sh.exec(IS_IN_VEHICLE, "=mrxplayer").unwrap();
    for expr in [
        "IsInVehicle('Helicopter') == false",
        "IsInVehicle() == false",
        "(function() Ride(HELI) return IsInVehicle('Helicopter') == 1 end)()",
        "IsInVehicle('Vehicle') == 1",
        "IsInVehicle() == 1",
        "IsInVehicle('Tank && !APC') == false",
        "(function() Ride(TANK) return IsInVehicle('Tank && !APC') == 1 end)()",
        "IsInVehicle('Helicopter') == false",
        "(function() Ride(APC) return IsInVehicle('Tank && !APC') == false end)()",
        "(function() Ride(TANK, HELI) return IsInVehicle('Vehicle') == 2 end)()",
    ] {
        check(&sh, expr);
    }
}

/// `mrxharmstrike.lua:42-46`: the three lines that use the filter run, and the loop over the targets too.
#[test]
fn shipped_harm_strike_lines_run() {
    let (sh, log) = host();
    sh.exec(
        r#"
        local uHero = PERSON
        local oFilter = ObjectFilter.Create()
        oFilter:SetFilter("AA (Medium)")
        oFilter:SetRelation(uHero, "<", 0)
        local tTargets = Pg.FastCollectGroundVehicles(0, 0, 0, 200, oFilter)
        nTargets = 0
        for i, uTarget in ipairs(tTargets) do nTargets = nTargets + 1 end
        "#,
        "=mrxharmstrike",
    )
    .unwrap();
    check(&sh, "nTargets == 0");
    assert_eq!(*log.borrow(), [("create", 1, 0), ("set", 1, 0)]);
}

/// A method call on anything that is no filter raises what it raised before there was a filter metatable.
#[test]
fn a_guid_nil_and_a_number_gain_no_methods() {
    let (sh, log) = host();
    sh.exec("f = ObjectFilter.Create()", "t").unwrap();
    for (value, kind) in [("HELI", "a userdata value"), ("nil", "a nil value"), ("7", "a number value")] {
        for call in ["x:SetFilter('Vehicle')", "x:Eval(HELI)", "local m = x.Eval"] {
            let got = error_of(&sh, &format!("local x = {value} {call}"));
            assert_eq!(got, format!("runtime error: t:1: attempt to index local 'x' ({kind})"), "{value} {call}");
        }
    }
    // A GUID whose bits are the filter's host handle is still only a GUID.
    let make = sh.lua().create_function(|_, ()| Ok(Guid(1))).unwrap();
    sh.lua().globals().set("MAKE", make).unwrap();
    sh.exec("one = MAKE()", "t").unwrap();
    check(&sh, "one ~= f and getmetatable(one) == nil and getmetatable(HELI) == nil");
    assert!(error_of(&sh, "local x = one x:Eval(HELI)").contains("attempt to index local 'x' (a userdata value)"));
    assert_eq!(*log.borrow(), [("create", 1, 0)]);
}

/// A filter handed to a binding reads as its host handle, by either call form and wherever a handle is read.
#[test]
fn a_filter_reads_as_its_host_handle() {
    let (sh, log) = host();
    sh.exec(
        "f = ObjectFilter.Create() g = ObjectFilter.Create() f:AddObject(HELI) ObjectFilter.AddObject(f, g) \
         f:SetFilter('Vehicle') a = f:Eval(TANK) b = ObjectFilter.Eval(f, PERSON)",
        "t",
    )
    .unwrap();
    check(&sh, "a == true and b == false");
    assert_eq!(
        *log.borrow(),
        [("create", 1, 0), ("create", 2, 0), ("add", 1, HELI), ("add", 1, 2), ("set", 1, 0), ("eval", 1, TANK), ("eval", 1, PERSON)]
    );
    let value: mercs2_luac::rt::Value = sh.lua().globals().get("g").unwrap();
    assert_eq!(Guid::from_value(&value), Guid(2));
}

/// Dropping a filter frees nothing (the exe's `_GC` by collection is not run), so an event that holds it keeps it; an
/// event takes the script's filter itself, not a new one.
#[test]
fn a_dropped_filter_stays_and_events_hold_it() {
    let (sh, log) = host();
    sh.exec(
        "local f = ObjectFilter.Create() f:SetFilter('Vehicle') \
         e = Event.Create(Event.ObjectDeath, { f }, function() end) assert(e) f = nil",
        "t",
    )
    .unwrap();
    sh.exec("collectgarbage('collect') collectgarbage('collect')", "t").unwrap();
    assert_eq!(*log.borrow(), [("create", 1, 0), ("set", 1, 0)]);
    drop(sh);
    assert_eq!(*log.borrow(), [("create", 1, 0), ("set", 1, 0)], "closing the state frees no filter");
}

/// `_GC` called by a script frees the host's filter; the userdata stays a userdata with its methods, which then find no
/// filter. No shipped script calls it.
#[test]
fn a_freed_filter_keeps_its_methods_and_passes_nothing() {
    let (sh, log) = host();
    sh.exec("f = ObjectFilter.Create() f:SetFilter('Vehicle') f:_GC()", "t").unwrap();
    for expr in [
        "type(f) == 'userdata' and getmetatable(f) == _OFMETATABLE",
        "f:Eval(HELI) == false",
        "f:SetFilter('Vehicle') == true",
        "f:Eval(HELI) == false",
        "ObjectFilter.Copy(f) == nil",
    ] {
        check(&sh, expr);
    }
    assert_eq!(log.borrow()[..3], [("create", 1, 0), ("set", 1, 0), ("gc", 1, 0)]);
}
