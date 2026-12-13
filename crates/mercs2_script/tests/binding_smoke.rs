//! Per-binding smoke coverage: EVERY `Required` cfunc across every namespace must resolve to a callable
//! Lua function after `register_engine`. This is the cheap ~1-assertion-per-binding guarantee — it does
//! NOT check a binding's return *value* (that's the behavioral hook tests in `game_hooks.rs` + the
//! coverage_report counts), but it catches the two failure modes that silently break a whole surface:
//!   1. a binding that is MISSING (never installed), and
//!   2. a binding CLOBBERED by a sibling namespace that shares the same Lua global and installs later
//!      (exactly the `pg_world` install overwriting `Pg.GetGuidByName`/`Spawn` that shipped and was
//!      caught only by an unrelated test — this test would have named it immediately).
//! With ~1086 Required cfuncs, that is ~1086 individual presence checks.

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_script::{EngineHost, ScriptHost, SharedHost};

/// A do-nothing host — enough to `register_engine` (only the non-default `EngineHost` methods need
/// bodies; everything else inherits the trait defaults). This test is about binding PRESENCE, not host
/// behavior, so every method is a trivial default.
#[derive(Default)]
struct SmokeHost {
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
}

impl EngineHost for SmokeHost {
    fn pg_spawn_from_camera(&mut self, _: &mercs2_script::CameraSpawnArgs) -> Result<u64, String> {
        Err("Pg.SpawnFromCamera: this smoke host models no camera".to_string())
    }
    fn pg_find_point_from_camera(&mut self, _: &mercs2_script::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
        Err("Pg.FindPointFromCamera: this smoke host models no camera".to_string())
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
    /// This host keeps no HibernationControl rows, so every key takes the default (`DAT_00DFDB5C`).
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
}

/// Every `Required` binding resolves to a callable Lua function (not `nil`, and its namespace global is
/// a table). Fails with the exact list of missing/clobbered bindings.
#[test]
fn every_required_binding_is_callable() {
    let host: SharedHost = Rc::new(RefCell::new(SmokeHost::default()));
    let sh = ScriptHost::bare().expect("bare host");
    let cov = sh.register_engine_reported(host).expect("register engine");

    let mut broken: Vec<String> = Vec::new();
    let mut checked = 0usize;
    for ns in &cov {
        for req in ns.required {
            checked += 1;
            // `type(<global>[name])` — "function" = installed & callable; "nil" = missing/clobbered;
            // "NO-GLOBAL" = the namespace table itself never installed.
            //
            // `global` may be DOTTED (`Graphics.FuelTrail`, `Human.Inventory`): retail nests those as
            // marker-delimited sub-tables inside a parent's `luaL_Reg` array, so the reimpl installs
            // them as child tables and the path has to be walked, not indexed once.
            let path: Vec<&str> = ns.global.split('.').collect();
            let walk = path
                .iter()
                .map(|seg| {
                    format!(
                        "g = g[\"{seg}\"]\n if type(g) ~= \"table\" then return \"NO-GLOBAL\" end\n"
                    )
                })
                .collect::<String>();
            let expr = format!(
                "local g = _G\n{walk}return type(g[\"{}\"])",
                req.name
            );
            let ty: String = sh.eval(&expr).unwrap_or_else(|e| format!("ERR({e})"));
            if ty != "function" {
                broken.push(format!("{}.{} -> {ty}", ns.global, req.name));
            }
        }
    }

    assert!(
        broken.is_empty(),
        "{}/{checked} required bindings are NOT callable (missing or clobbered by a shared-global sibling):\n{}",
        broken.len(),
        broken.join("\n")
    );
}

/// `Ai.SetSpawnList` is an error naming the unported override chain, not a recorded no-op.
#[test]
fn set_spawn_list_is_a_named_error() {
    let host: SharedHost = Rc::new(RefCell::new(SmokeHost::default()));
    let sh = ScriptHost::bare().expect("bare host");
    sh.register_engine_reported(host).expect("register engine");
    let out: String = sh
        .eval("local ok, e = pcall(Ai.SetSpawnList, \"Spawnlist (A)\", nil, true, {}) return tostring(ok) .. \" \" .. tostring(e)")
        .expect("eval");
    assert!(out.starts_with("false ") && out.contains("0x005A5180"), "{out}");
}
