//! New file: the argument rules of the six `Pg.FastCollect*` functions have no test of their own, and `fnv_script_filter2.rs` only records the filter calls.
//!
//! The exe: `0x0059FC30` reads three numbers (or numeric strings) as the point, else the point is the origin and reading
//! goes on at argument 1; `0x0059F780` reads a number as the radius, else -1.0; the next argument is the filter
//! (`0x02920000` -> `0x005F79F0`). The classes (`0x005D3950`) are Humans [1], Buildings [6], Tanks [3], Helicopters [4],
//! GroundVehicles [3, 2], Flying [8, 4].

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_core::{GuidMap, ObjectFilterRegistry};
use mercs2_script::{EngineHost, Guid, ScriptHost, SharedHost};

/// What the host was asked, in order.
#[derive(Clone, Debug, PartialEq)]
enum Event {
    Create(u64),
    Set(u64, String),
    Add(u64, u64, bool),
    Gc(u64),
    /// `objects_of_class_in_sphere` with the filter as it stood at the call: its handle, expression and include set.
    Sphere { classes: Vec<i32>, centre: [f32; 3], radius: f32, filter: Option<(u64, String, Vec<u64>)> },
}

type Log = Rc<RefCell<Vec<Event>>>;

struct Host {
    guids: Rc<RefCell<GuidMap>>,
    filters: ObjectFilterRegistry,
    found: Vec<u64>,
    log: Log,
}

const HELI: u64 = 0x4000_0001;
const TANK: u64 = 0x4000_0002;
const APC: u64 = 0x4000_0003;
const PERSON: u64 = 0x4000_0004;

impl EngineHost for Host {
    fn pg_spawn_from_camera(&mut self, _: &mercs2_script::CameraSpawnArgs) -> Result<u64, String> {
        Err("this host models no camera".to_string())
    }
    fn pg_find_point_from_camera(&mut self, _: &mercs2_script::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
        Err("this host models no camera".to_string())
    }
    fn log(&mut self, _source: &str, _msg: &str) {}
    fn guids(&self) -> Rc<RefCell<GuidMap>> {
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

    fn objects_of_class_in_sphere(&mut self, classes: &[i32], centre: [f32; 3], radius: f32, filter: Option<u64>) -> Vec<u64> {
        let filter = filter.map(|h| {
            let f = self.filters.get(h).unwrap_or_else(|| panic!("filter {h} is not live at the call"));
            (h, f.expr.clone(), f.include.clone())
        });
        self.log.borrow_mut().push(Event::Sphere { classes: classes.to_vec(), centre, radius, filter });
        self.found.clone()
    }
    fn object_filter_create(&mut self) -> u64 {
        let handle = self.filters.create();
        self.log.borrow_mut().push(Event::Create(handle));
        handle
    }
    fn object_filter_set_expr(&mut self, handle: u64, expr: &str) {
        self.log.borrow_mut().push(Event::Set(handle, expr.to_string()));
        if let Some(f) = self.filters.get_mut(handle) {
            f.expr = expr.to_string();
        }
    }
    fn object_filter_add(&mut self, handle: u64, guid: u64, exclude: bool) {
        self.log.borrow_mut().push(Event::Add(handle, guid, exclude));
        if let Some(f) = self.filters.get_mut(handle) {
            f.add(guid, exclude);
        }
    }
    fn object_filter_live(&self, handle: u64) -> bool {
        self.filters.get(handle).is_some()
    }
    fn object_filter_gc(&mut self, handle: u64) {
        self.log.borrow_mut().push(Event::Gc(handle));
        self.filters.remove(handle);
    }
}

/// A script host over [`Host`] answering `found`, with `HELI`, `TANK`, `APC` and `PERSON` as globals.
fn setup(found: &[u64]) -> (ScriptHost, Log) {
    let log = Log::default();
    let host: SharedHost = Rc::new(RefCell::new(Host {
        guids: Rc::default(),
        filters: ObjectFilterRegistry::new(),
        found: found.to_vec(),
        log: log.clone(),
    }));
    let sh = ScriptHost::bare().expect("bare host");
    sh.register_engine(host).expect("register engine");
    for (name, guid) in [("HELI", HELI), ("TANK", TANK), ("APC", APC), ("PERSON", PERSON)] {
        let make = sh.lua().create_function(move |_, ()| Ok(Guid::from(guid))).expect("function");
        sh.lua().globals().set("MAKE", make).expect("global");
        sh.exec(&format!("{name} = MAKE()"), "setup").expect("handle");
    }
    (sh, log)
}

/// Runs `src`, which must set the global `R` to the call's result. Returns the guids of `R` in order, and the events
/// the host logged during `src`.
fn call(sh: &ScriptHost, log: &Log, src: &str) -> (Vec<u64>, Vec<Event>) {
    let mark = log.borrow().len();
    sh.exec(src, "=t").unwrap_or_else(|e| panic!("{src}: {e}"));
    let events = log.borrow()[mark..].to_vec();
    let count: f32 = sh.eval("return #R").unwrap_or_else(|e| panic!("{src}: {e}"));
    let guids = (1..=count as usize)
        .map(|i| sh.eval::<Guid>(&format!("return R[{i}]")).unwrap_or_else(|e| panic!("{src}: {e}")).raw())
        .collect();
    (guids, events)
}

/// The events of a call with no `R`: only `src`'s own.
fn run(sh: &ScriptHost, log: &Log, src: &str) -> Vec<Event> {
    let mark = log.borrow().len();
    sh.exec(src, "=t").unwrap_or_else(|e| panic!("{src}: {e}"));
    log.borrow()[mark..].to_vec()
}

fn sphere(classes: &[i32], centre: [f32; 3], radius: f32, filter: Option<(u64, &str, &[u64])>) -> Event {
    Event::Sphere {
        classes: classes.to_vec(),
        centre,
        radius,
        filter: filter.map(|(h, expr, include)| (h, expr.to_string(), include.to_vec())),
    }
}

/// Each function asks its own classes, in the exe's order, with no point, radius -1 and no filter.
#[test]
fn fast_collect_each_function_asks_its_classes_in_order() {
    let rows: [(&str, &[i32]); 6] = [
        ("FastCollectHumans", &[1]),
        ("FastCollectBuildings", &[6]),
        ("FastCollectTanks", &[3]),
        ("FastCollectHelicopters", &[4]),
        ("FastCollectGroundVehicles", &[3, 2]),
        ("FastCollectFlying", &[8, 4]),
    ];
    for (name, classes) in rows {
        let (sh, log) = setup(&[HELI, TANK]);
        let (guids, events) = call(&sh, &log, &format!("R = Pg.{name}()"));
        assert_eq!(events, [sphere(classes, [0.0; 3], -1.0, None)], "{name}");
        assert_eq!(guids, [HELI, TANK], "{name}: the host's answer, in its order");
    }
}

/// The point and the radius are read from the arguments as `0x0059FC30` and `0x0059F780` read them.
#[test]
fn fast_collect_point_and_radius_come_from_the_arguments() {
    let cases: [(&str, [f32; 3], f32); 6] = [
        // Three numbers: the point; no radius: -1.
        ("R = Pg.FastCollectHumans(1, 2, 3)", [1.0, 2.0, 3.0], -1.0),
        // A fourth number is the radius.
        ("R = Pg.FastCollectHumans(1, 2, 3, 50)", [1.0, 2.0, 3.0], 50.0),
        // Radius 0 is a radius (no distance test), not the filter.
        ("R = Pg.FastCollectHumans(1, 2, 3, 0)", [1.0, 2.0, 3.0], 0.0),
        // Numeric strings are numbers for the point.
        ("R = Pg.FastCollectHumans('1', '2', '3')", [1.0, 2.0, 3.0], -1.0),
        // Fewer than three numbers: the point is the origin and the first argument is the radius.
        ("R = Pg.FastCollectHumans(5)", [0.0; 3], 5.0),
        // The origin with no arguments at all.
        ("R = Pg.FastCollectHumans()", [0.0; 3], -1.0),
    ];
    for (src, centre, radius) in cases {
        let (sh, log) = setup(&[HELI]);
        let (_, events) = call(&sh, &log, src);
        assert_eq!(events, [sphere(&[1], centre, radius, None)], "{src}");
    }
}

/// Two arguments that are not a point: the origin, the first is the radius, and the second is a filter (a number is
/// an empty filter).
#[test]
fn fast_collect_a_short_point_reads_the_rest_from_argument_one() {
    let (sh, log) = setup(&[HELI]);
    let (_, events) = call(&sh, &log, "R = Pg.FastCollectHumans(1, 2)");
    assert_eq!(
        events,
        [Event::Create(1), sphere(&[1], [0.0; 3], 1.0, Some((1, "", &[]))), Event::Gc(1)],
        "radius 1, and 2 is an empty filter the call frees"
    );
}

/// The filter argument's cases: absent and number 0 pass everything; nil, false, true, a function and any other
/// number are an empty filter that matches nothing; a string is a label expression. A filter the call made is freed
/// after the call.
#[test]
fn fast_collect_filter_argument_cases() {
    let none = [sphere(&[1], [1.0, 2.0, 3.0], 50.0, None)];
    let cases: Vec<(&str, Vec<Event>)> = vec![
        ("R = Pg.FastCollectHumans(1, 2, 3, 50)", none.to_vec()),
        ("R = Pg.FastCollectHumans(1, 2, 3, 50, 0)", none.to_vec()),
        ("R = Pg.FastCollectHumans(1, 2, 3, -1, 0)", vec![sphere(&[1], [1.0, 2.0, 3.0], -1.0, None)]),
        (
            "R = Pg.FastCollectHumans(1, 2, 3, 50, nil)",
            vec![Event::Create(1), sphere(&[1], [1.0, 2.0, 3.0], 50.0, Some((1, "", &[]))), Event::Gc(1)],
        ),
        (
            "R = Pg.FastCollectHumans(1, 2, 3, 50, 7)",
            vec![Event::Create(1), sphere(&[1], [1.0, 2.0, 3.0], 50.0, Some((1, "", &[]))), Event::Gc(1)],
        ),
        (
            "R = Pg.FastCollectHumans(1, 2, 3, 50, false)",
            vec![Event::Create(1), sphere(&[1], [1.0, 2.0, 3.0], 50.0, Some((1, "", &[]))), Event::Gc(1)],
        ),
        (
            "R = Pg.FastCollectHumans(1, 2, 3, 50, true)",
            vec![Event::Create(1), sphere(&[1], [1.0, 2.0, 3.0], 50.0, Some((1, "", &[]))), Event::Gc(1)],
        ),
        (
            "R = Pg.FastCollectHumans(1, 2, 3, 50, function() end)",
            vec![Event::Create(1), sphere(&[1], [1.0, 2.0, 3.0], 50.0, Some((1, "", &[]))), Event::Gc(1)],
        ),
        (
            "R = Pg.FastCollectHumans(1, 2, 3, 50, 'Vehicle')",
            vec![
                Event::Create(1),
                Event::Set(1, "Vehicle".into()),
                sphere(&[1], [1.0, 2.0, 3.0], 50.0, Some((1, "Vehicle", &[]))),
                Event::Gc(1),
            ],
        ),
    ];
    for (src, want) in cases {
        let (sh, log) = setup(&[HELI]);
        let (_, events) = call(&sh, &log, src);
        assert_eq!(events, want, "{src}");
    }
}

/// With no radius, the filter is the fourth argument: `(x, y, z, nil)` is radius -1 and an empty filter.
#[test]
fn fast_collect_nil_in_the_radius_place_is_an_empty_filter() {
    let (sh, log) = setup(&[HELI]);
    let (_, events) = call(&sh, &log, "R = Pg.FastCollectHumans(1, 2, 3, nil)");
    assert_eq!(
        events,
        [Event::Create(1), sphere(&[1], [1.0, 2.0, 3.0], -1.0, Some((1, "", &[]))), Event::Gc(1)],
        "radius -1 and an empty filter"
    );
}

/// `(x, y, z, "Label")`: radius -1 and the label filter, which the call makes and frees.
#[test]
fn fast_collect_a_label_in_the_radius_place_is_the_filter() {
    let (sh, log) = setup(&[HELI]);
    let (_, events) = call(&sh, &log, "R = Pg.FastCollectTanks(1, 2, 3, 'Label')");
    assert_eq!(
        events,
        [
            Event::Create(1),
            Event::Set(1, "Label".into()),
            sphere(&[3], [1.0, 2.0, 3.0], -1.0, Some((1, "Label", &[]))),
            Event::Gc(1),
        ]
    );
}

/// A filter handle from `ObjectFilter.Create()` is that very filter: the call reads its expression and set as they
/// are, and does not free it, so a later call still has it.
#[test]
fn fast_collect_a_filter_handle_is_that_filter_and_is_not_freed() {
    let (sh, log) = setup(&[HELI]);
    let setup_events = run(&sh, &log, "f = ObjectFilter.Create() f:SetFilter('Vehicle') f:AddObject(HELI)");
    assert_eq!(setup_events, [Event::Create(1), Event::Set(1, "Vehicle".into()), Event::Add(1, HELI, false)]);
    let (guids, events) = call(&sh, &log, "R = Pg.FastCollectHumans(1, 2, 3, 50, f)");
    assert_eq!(events, [sphere(&[1], [1.0, 2.0, 3.0], 50.0, Some((1, "Vehicle", &[HELI])))], "the handle 1 is the filter itself");
    assert_eq!(guids, [HELI], "the host's answer");
    let (_, events) = call(&sh, &log, "R = Pg.FastCollectTanks(f)");
    assert_eq!(
        events,
        [sphere(&[3], [0.0; 3], -1.0, Some((1, "Vehicle", &[HELI])))],
        "the filter is still live after the first call"
    );
}

/// `Pg.FastCollect*` answers the host's list as a table, in the host's order.
#[test]
fn fast_collect_the_table_has_the_guids_in_order() {
    let (sh, log) = setup(&[PERSON, APC, HELI, TANK]);
    let (guids, _) = call(&sh, &log, "R = Pg.FastCollectBuildings(0, 0, 0, 10)");
    assert_eq!(guids, [PERSON, APC, HELI, TANK]);
    let (sh, log) = setup(&[]);
    let (guids, _) = call(&sh, &log, "R = Pg.FastCollectFlying()");
    assert!(guids.is_empty(), "an empty answer is an empty table");
}
