//! `Object.InsideBoundary` (`0x005CF790`) and `Object.OutsideBoundary` (`0x005CF880`) through the Lua bindings, on a host that
//! holds the rows the exe's reads give: the object's and the region's transforms (GetTransform `0x665AF0`) and a sphere row.
//! The answers are `FUN_005CF6C0`'s, as `mercs2_script::boundary::inside_query` decides them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mercs2_script::{EngineHost, Guid, ScriptHost, SharedHost};

/// An object at (3, 0, 4): 25 from the origin.
const OBJ_NEAR: u64 = 0x4000_0010;
/// An object at (30, 0, 0): 900 from the origin.
const OBJ_FAR: u64 = 0x4000_0011;
/// An object with no transform row.
const OBJ_NOROW: u64 = 0x4000_0012;
/// A region with a sphere row of radius 10 at the origin.
const REG_SPHERE: u64 = 0x4000_0100;
/// A region with a transform and no shape row.
const REG_SHAPELESS: u64 = 0x4000_0101;
/// A region with no transform row.
const REG_NOROW: u64 = 0x4000_0102;

/// The host: transforms by guid and sphere radii by region guid. Nothing else is read by these two bindings.
#[derive(Default)]
struct Host {
    places: HashMap<u64, [f32; 3]>,
    spheres: HashMap<u64, f32>,
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
}

impl EngineHost for Host {
    fn log(&mut self, _source: &str, _msg: &str) {}
    fn guids(&self) -> Rc<RefCell<mercs2_core::GuidMap>> {
        self.guids.clone()
    }
    fn net_client_send(&mut self, _slot: u8, _message: [u8; 8]) {}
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
        Err("this host spawns nothing".to_string())
    }
    fn pg_spawn_from_camera(&mut self, _: &mercs2_script::CameraSpawnArgs) -> Result<u64, String> {
        Err("this host models no camera".to_string())
    }
    fn pg_find_point_from_camera(&mut self, _: &mercs2_script::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
        Err("this host models no camera".to_string())
    }
    fn object_set_name(&mut self, _guid: u64, _name: &str) {}
    fn object_set_position(&mut self, _guid: u64, _pos: [f32; 3]) {}
    fn object_set_yaw(&mut self, _guid: u64, _yaw: f32) {}
    fn teleport_hero(&mut self, _pos: [f32; 3]) {}
    fn boundary_transform(&self, guid: u64) -> Option<[f32; 3]> {
        self.places.get(&guid).copied()
    }
    fn boundary_sphere_radius(&self, region: u64) -> Option<f32> {
        self.spheres.get(&region).copied()
    }
}

/// A bare script host with the engine registered and the guids as globals: NEAR, FAR, NOOBJ, SPHERE, SHAPELESS, NOREG.
fn host() -> ScriptHost {
    let places = HashMap::from([
        (OBJ_NEAR, [3.0, 0.0, 4.0]),
        (OBJ_FAR, [30.0, 0.0, 0.0]),
        (REG_SPHERE, [0.0, 0.0, 0.0]),
        (REG_SHAPELESS, [0.0, 0.0, 0.0]),
    ]);
    let spheres = HashMap::from([(REG_SPHERE, 10.0)]);
    let host: SharedHost = Rc::new(RefCell::new(Host { places, spheres, ..Default::default() }));
    let sh = ScriptHost::bare().expect("a bare script host");
    sh.register_engine(host).expect("the engine registers");
    let globals = [
        ("NEAR", OBJ_NEAR),
        ("FAR", OBJ_FAR),
        ("NOOBJ", OBJ_NOROW),
        ("SPHERE", REG_SPHERE),
        ("SHAPELESS", REG_SHAPELESS),
        ("NOREG", REG_NOROW),
    ];
    for (name, guid) in globals {
        sh.lua().globals().set(name, Guid::from(guid)).expect("a global");
    }
    sh
}

/// The Lua value `call` returns, as its kind: `nil`, `true`, `false`, or `other` for anything else.
fn answer(sh: &ScriptHost, call: &str) -> String {
    sh.eval::<String>(&format!(
        "local r = {call}; if r == nil then return 'nil' elseif r == true then return 'true' elseif r == false then return 'false' end return 'other'"
    ))
    .expect("the call runs")
}

#[test]
fn inside_boundary_answers_nil_or_the_containment() {
    let sh = host();
    let cases = [
        ("Object.InsideBoundary()", "nil"),
        ("Object.InsideBoundary('x', SPHERE)", "nil"),
        ("Object.InsideBoundary(NEAR)", "nil"),
        ("Object.InsideBoundary(NOOBJ, SPHERE)", "nil"),
        ("Object.InsideBoundary(NEAR, NOREG)", "nil"),
        ("Object.InsideBoundary(NEAR, 'x')", "nil"),
        ("Object.InsideBoundary(NEAR, SHAPELESS)", "false"),
        ("Object.InsideBoundary(NEAR, SPHERE)", "true"),
        ("Object.InsideBoundary(FAR, SPHERE)", "false"),
        ("Object.InsideBoundary(NEAR, SPHERE, true)", "true"),
        ("Object.InsideBoundary(FAR, SPHERE, 'x')", "false"),
    ];
    for (call, want) in cases {
        assert_eq!(answer(&sh, call), want, "{call}");
    }
}

#[test]
fn outside_boundary_is_the_negation_and_nil_where_inside_is_nil() {
    let sh = host();
    let cases = [
        ("Object.OutsideBoundary()", "nil"),
        ("Object.OutsideBoundary('x', SPHERE)", "nil"),
        ("Object.OutsideBoundary(NEAR)", "nil"),
        ("Object.OutsideBoundary(NOOBJ, SPHERE)", "nil"),
        ("Object.OutsideBoundary(NEAR, NOREG)", "nil"),
        ("Object.OutsideBoundary(NEAR, 'x')", "nil"),
        ("Object.OutsideBoundary(NEAR, SHAPELESS)", "true"),
        ("Object.OutsideBoundary(NEAR, SPHERE)", "false"),
        ("Object.OutsideBoundary(FAR, SPHERE)", "true"),
        ("Object.OutsideBoundary(NEAR, SPHERE, true)", "false"),
        ("Object.OutsideBoundary(FAR, SPHERE, 'x')", "true"),
    ];
    for (call, want) in cases {
        assert_eq!(answer(&sh, call), want, "{call}");
    }
}
