//! Job script_c020: the `_GuiInternal` widget bindings and the `Human` bindings against the exe's own bytes. Each test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for one exe function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), builds the
//! port's widget tree from the case's input blocks, calls the binding through the script host's Lua VM with the Lua
//! arguments the case's stack holds, and compares what the exe pushed and wrote with what the binding returned and stored.
//!
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --dump
//! <20261021_chris-jacobs-mid-mission.dmp> --out tests/fn_vectors/<va>.vec` (the dump resolves the SecuROM slot `0x24550F0`
//! behind the number reader `0x59F780`).

mod support {
    use std::cell::RefCell;
    use std::rc::Rc;

    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_luac::rt::{Function, LightUserData, MultiValue, Table, Value};
    use mercs2_script::{EngineHost, ScriptHost, SharedHost};
    use mercs2_ui::{WidgetKind, WidgetTree};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case must have returned; the cases it holds.
    pub fn returned(v: &Vectors) -> Vec<&Case> {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case must return");
        assert!(!ok.is_empty(), "the vectors file has cases");
        ok
    }

    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// The host the bindings read: only the widget tree.
    pub struct HudHost {
        pub tree: WidgetTree,
        guids: Rc<RefCell<mercs2_core::GuidMap>>,
    }

    impl EngineHost for HudHost {
        fn pg_spawn_from_camera(&mut self, _: &mercs2_script::CameraSpawnArgs) -> Result<u64, String> {
            Err("no camera".to_string())
        }
        fn pg_find_point_from_camera(&mut self, _: &mercs2_script::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
            Err("no camera".to_string())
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
        fn hud(&mut self) -> Option<&mut WidgetTree> {
            Some(&mut self.tree)
        }
        fn hud_ref(&self) -> Option<&WidgetTree> {
            Some(&self.tree)
        }
    }

    /// A script host with the bindings installed over a host that owns an empty widget tree.
    pub fn bare_host() -> (ScriptHost, Rc<RefCell<HudHost>>) {
        let host = Rc::new(RefCell::new(HudHost { tree: WidgetTree::new(), guids: Rc::default() }));
        let shared: SharedHost = host.clone();
        let sh = ScriptHost::bare().expect("bare host");
        sh.register_engine_reported(shared).expect("register engine");
        (sh, host)
    }

    /// The port widget kind of an exe widget type word (`[widget+0x10]`): 1 Image, 2 Text, 4 Movie, 6 Flash, 7 Sprite;
    /// any other type has no data of its own in the port.
    pub fn kind_of(exe_type: u32) -> WidgetKind {
        match exe_type {
            1 => WidgetKind::Image,
            2 => WidgetKind::Text,
            3 => WidgetKind::Minimap,
            4 => WidgetKind::Movie,
            6 => WidgetKind::Flash,
            7 => WidgetKind::Sprite,
            _ => WidgetKind::Container,
        }
    }

    /// The exe's widget table of a case, as the specs build it: `mgr` (the manager block, capacity index at `+0x4C`),
    /// `arr` (the slot array, entries 1..3 -> the blocks `blocks[0]`, `blocks[1]`, `blocks[0]`).
    pub struct Table3<'a> {
        pub cap: u32,
        pub blocks: [&'a [u8]; 2],
    }

    impl Table3<'_> {
        /// The block entry `id` names, if the exe reaches one: `0 <= id <= cap` and a non-null entry (entry 0 is null).
        pub fn block(&self, id: i32) -> Option<usize> {
            if id < 0 || id as u32 > self.cap {
                return None;
            }
            match id {
                1 | 3 => Some(0),
                2 => Some(1),
                _ => None,
            }
        }
    }

    /// Build the port tree for the case: one port widget per distinct block the exe can reach, with `fill` setting its
    /// data from the block; returns the port id each exe id (0..=3) maps to (a number no widget has for an id the exe
    /// does not resolve).
    pub fn build_tree(host: &Rc<RefCell<HudHost>>, t: &Table3<'_>, mut fill: impl FnMut(&mut mercs2_ui::Widget, &[u8])) -> [u64; 4] {
        let mut h = host.borrow_mut();
        h.tree = WidgetTree::new();
        let mut made: [Option<u64>; 2] = [None, None];
        let mut ids = [9_000u64; 4];
        for id in 0..4i32 {
            if let Some(b) = t.block(id) {
                let pid = *made[b].get_or_insert_with(|| {
                    let pid = h.tree.create(kind_of(word_at(t.blocks[b], 0x10)));
                    if let Some(w) = h.tree.get_mut(pid) {
                        fill(w, t.blocks[b]);
                    }
                    pid
                });
                ids[id as usize] = pid;
            }
        }
        ids
    }

    /// The Lua arguments of the exe stack's slots `0..n` (value word, tag word per 8 bytes): tag 0 nil, 1 boolean, 2 a
    /// handle (slot 0: the port's widget id for the exe id in the value word, from `ids`), 3 number (f32 bits).
    pub fn lua_args(stk: &[u8], n: usize, ids: &[u64; 4]) -> Vec<Value> {
        (0..n)
            .map(|i| {
                let (v, tag) = (word_at(stk, 8 * i), word_at(stk, 8 * i + 4));
                match tag {
                    0 => Value::Nil,
                    1 => Value::Boolean(v != 0),
                    2 if i == 0 => {
                        let id = v as i32;
                        let port = if (0..4).contains(&id) { ids[id as usize] } else { 9_000 + u64::from(v) % 7 };
                        Value::Number(port as f32)
                    }
                    2 => Value::LightUserData(LightUserData(v as usize as *mut std::ffi::c_void)),
                    3 => Value::Number(f32::from_bits(v)),
                    other => panic!("tag {other} is not built by these specs"),
                }
            })
            .collect()
    }

    /// Call `_GuiInternal.<name>(args)` through the Lua VM.
    pub fn call(sh: &ScriptHost, name: &str, args: Vec<Value>) -> Vec<Value> {
        let t: Table = sh.lua().globals().get("_GuiInternal").expect("_GuiInternal is installed");
        let f: Function = t.get(name).expect("the binding exists");
        let r: MultiValue = f.call(MultiValue::from_vec(args)).expect("the binding runs");
        r.into_vec()
    }

    /// The values the exe pushed (the first `eax` slots from the old top): `None` for a nil (tag 0), `Some(bits)` for a
    /// number (tag 3).
    pub fn exe_pushes(eax: u32, l_in: &[u8], l_out: &[u8], stk_out: &[u8], stk_base: u32) -> Vec<Option<u32>> {
        let top_in = word_at(l_in, 8).wrapping_sub(stk_base) as usize;
        let top_out = word_at(l_out, 8).wrapping_sub(stk_base) as usize;
        assert_eq!(top_out, top_in + 8 * eax as usize, "the top moved by the values pushed");
        (0..eax as usize)
            .map(|i| match word_at(stk_out, top_in + 8 * i + 4) {
                0 => None,
                3 => Some(word_at(stk_out, top_in + 8 * i)),
                tag => panic!("the exe pushed tag {tag}"),
            })
            .collect()
    }

    /// The port's returned values against the exe's pushed ones, bit for bit.
    pub fn assert_pushes(port: &[Value], exe: &[Option<u32>], case: u32) {
        assert_eq!(port.len(), exe.len(), "the number of values returned, case {case}");
        for (p, e) in port.iter().zip(exe) {
            match (p, e) {
                (Value::Nil, None) => {}
                (Value::Number(f), Some(bits)) => assert_eq!(f.to_bits(), *bits, "the number returned, case {case}"),
                (p, e) => panic!("the port returned {p:?}, the exe pushed {e:?}, case {case}"),
            }
        }
    }
}

use support::{bare_host, build_tree, call, lua_args, word_at, Table3};

/// What a Flash verb leaves of the exe's widget byte `+0x1D4` (1 = paused) against the port's `playing`.
#[derive(Clone, Copy)]
enum FlashVerb {
    /// `0x5BA9F0` / `0x5BAAB0`: the byte is written; the port's `playing` is its negation.
    Writes,
    /// `0x5BAB70`: the byte is not written (the callee `0x61BFE0` only restarts the player); the port leaves `playing` alone.
    RestartKeepsByte,
}

/// One `_GuiInternal` Flash verb over a table of up to two widget blocks. Inputs of a case: L, ci, stk, objA, mgr, arr, w1,
/// w2; outputs: eax, L, stk, w1, w2.
fn run_flash_verb(file: &str, function: &str, binding: &str, verb: FlashVerb) {
    let v = support::load(file, function);
    let (sh, host) = bare_host();
    for c in support::returned(&v) {
        let (l_in, stk_in, mgr, w1, w2) = (&c.inputs[0], &c.inputs[2], &c.inputs[4], &c.inputs[6], &c.inputs[7]);
        let stk_base = word_at(l_in, 12);
        let table = Table3 { cap: word_at(mgr, 0x4C), blocks: [w1, w2] };
        let ids = build_tree(&host, &table, |w, b| {
            if let Some(f) = w.flash.as_mut() {
                f.playing = word_at(b, 0x1D4) & 0xFF == 0;
            }
        });
        let out = call(&sh, binding, lua_args(stk_in, 1, &ids));
        let exe = support::exe_pushes(word_at(&c.outputs[0], 0), l_in, &c.outputs[1], &c.outputs[2], stk_base);
        support::assert_pushes(&out, &exe, c.index);
        assert_eq!(&c.outputs[4][..], w2, "the second block is never written, case {}", c.index);
        if table.block(1).is_none() && table.block(3).is_none() {
            continue;
        }
        let id = if table.block(1).is_some() { ids[1] } else { ids[3] };
        let h = host.borrow();
        let exe_paused = word_at(&c.outputs[3], 0x1D4) & 0xFF != 0;
        if let Some(f) = h.tree.get(id).and_then(|w| w.flash.as_ref()) {
            match verb {
                FlashVerb::Writes => assert_eq!(f.playing, !exe_paused, "paused byte vs playing, case {}", c.index),
                FlashVerb::RestartKeepsByte => {
                    assert_eq!(exe_paused, word_at(w1, 0x1D4) & 0xFF != 0, "the exe leaves +0x1D4 alone, case {}", c.index);
                    assert_eq!(f.playing, !exe_paused, "the port leaves playing alone, case {}", c.index);
                }
            }
        } else {
            assert_eq!(&c.outputs[3][..], w1, "a non-Flash block is never written, case {}", c.index);
        }
    }
}

/// `0x005BA9F0` `_GuiInternal.PauseFlash`: a Flash widget's pause byte `+0x1D4` is set (callee `0x61BF60`); nothing is
/// returned; one nil for an absent / unknown id or another widget type.
#[test]
fn fn_005ba9f0_pause_flash() {
    run_flash_verb(include_str!("fn_vectors/005ba9f0.vec"), "0x005ba9f0", "PauseFlash", FlashVerb::Writes);
}

/// `0x005BAAB0` `_GuiInternal.PlayFlash`: the pause byte `+0x1D4` is cleared (callee `0x61BFA0`).
#[test]
fn fn_005baab0_play_flash() {
    run_flash_verb(include_str!("fn_vectors/005baab0.vec"), "0x005baab0", "PlayFlash", FlashVerb::Writes);
}

/// `0x005BAB70` `_GuiInternal.RestartFlash`: the player restart (callee `0x61BFE0`, nothing to write with no player);
/// returned values and the untouched pause byte compared.
#[test]
fn fn_005bab70_restart_flash() {
    run_flash_verb(include_str!("fn_vectors/005bab70.vec"), "0x005bab70", "RestartFlash", FlashVerb::RestartKeepsByte);
}

/// `0x005BB0A0` `_GuiInternal.SetFlashTesselationAllowed`: a Flash widget with a boolean (or nil) argument 2 answers
/// nothing (the exe's `0x61B4D0` writes nothing with no Flash player); one nil for an absent / unknown id, another widget
/// type, or an argument 2 that is absent or neither boolean nor nil. `args_slots` is the number of stack slots the spec's
/// stack holds below the top. Inputs of a case: L, ci, stk, objA, mgr, arr, w1, w2; outputs: eax, L, stk, w1, w2.
fn run_tesselation(file: &str, function: &str, args_slots: usize) {
    let v = support::load(file, function);
    let (sh, host) = bare_host();
    for c in support::returned(&v) {
        let (l_in, stk_in, mgr, w1, w2) = (&c.inputs[0], &c.inputs[2], &c.inputs[4], &c.inputs[6], &c.inputs[7]);
        let stk_base = word_at(l_in, 12);
        let table = Table3 { cap: word_at(mgr, 0x4C), blocks: [w1, w2] };
        let ids = build_tree(&host, &table, |_, _| {});
        let out = call(&sh, "SetFlashTesselationAllowed", lua_args(stk_in, args_slots, &ids));
        let exe = support::exe_pushes(word_at(&c.outputs[0], 0), l_in, &c.outputs[1], &c.outputs[2], stk_base);
        support::assert_pushes(&out, &exe, c.index);
        assert_eq!(&c.outputs[3][..], w1, "no write with no Flash player, case {}", c.index);
        assert_eq!(&c.outputs[4][..], w2, "the second block is never written, case {}", c.index);
    }
}

#[test]
fn fn_005bb0a0_set_flash_tesselation_allowed() {
    run_tesselation(include_str!("fn_vectors/005bb0a0.vec"), "0x005bb0a0", 2);
}

/// The same binding with one stack value only: argument 2 is absent.
#[test]
fn fn_005bb0a0_set_flash_tesselation_allowed_no_argument_2() {
    run_tesselation(include_str!("fn_vectors/005bb0a0_n1.vec"), "0x005bb0a0", 1);
}

/// `0x005BC000` `_GuiInternal.HaltSpriteAnimation`: a Sprite widget's animating byte `+0x1F5` is cleared when set
/// (callee `0x627CD0`); nothing returned; one nil for an absent / unknown id or another widget type.
#[test]
fn fn_005bc000_halt_sprite_animation() {
    let v = support::load(include_str!("fn_vectors/005bc000.vec"), "0x005bc000");
    let (sh, host) = bare_host();
    for c in support::returned(&v) {
        let (l_in, stk_in, mgr, w1, w2) = (&c.inputs[0], &c.inputs[2], &c.inputs[4], &c.inputs[6], &c.inputs[7]);
        let stk_base = word_at(l_in, 12);
        let table = Table3 { cap: word_at(mgr, 0x4C), blocks: [w1, w2] };
        let ids = build_tree(&host, &table, |w, b| {
            if let Some(s) = w.sprite.as_mut() {
                s.animating = (word_at(b, 0x1F4) >> 8) & 0xFF != 0;
            }
        });
        let out = call(&sh, "HaltSpriteAnimation", lua_args(stk_in, 1, &ids));
        let exe = support::exe_pushes(word_at(&c.outputs[0], 0), l_in, &c.outputs[1], &c.outputs[2], stk_base);
        support::assert_pushes(&out, &exe, c.index);
        assert_eq!(&c.outputs[4][..], w2, "the second block is never written, case {}", c.index);
        if table.block(1).is_none() && table.block(3).is_none() {
            continue;
        }
        let id = if table.block(1).is_some() { ids[1] } else { ids[3] };
        let h = host.borrow();
        match h.tree.get(id).and_then(|w| w.sprite.as_ref()) {
            Some(s) => assert_eq!(s.animating, (word_at(&c.outputs[3], 0x1F4) >> 8) & 0xFF != 0, "animating, case {}", c.index),
            None => assert_eq!(&c.outputs[3][..], w1, "a non-Sprite block is never written, case {}", c.index),
        }
    }
}

/// What `Human.<name>` answers over the Lua VM for the single argument the case's stack slot 0 holds, against what the
/// exe left: tag 0 nil, 1 boolean, 2 a handle (the word as a light userdata), 3 a number (f32 bits).
mod human {
    use mercs2_luac::rt::{Function, LightUserData, MultiValue, Table, Value};

    use super::support::{self, word_at};

    /// The exe's pushed values as Lua values: tag 0 nil, tag 1 boolean.
    fn exe_values(eax: u32, l_in: &[u8], l_out: &[u8], stk_out: &[u8], stk_base: u32) -> Vec<Value> {
        let top_in = word_at(l_in, 8).wrapping_sub(stk_base) as usize;
        let top_out = word_at(l_out, 8).wrapping_sub(stk_base) as usize;
        assert_eq!(top_out, top_in + 8 * eax as usize, "the top moved by the values pushed");
        (0..eax as usize)
            .map(|i| match word_at(stk_out, top_in + 8 * i + 4) {
                0 => Value::Nil,
                1 => Value::Boolean(word_at(stk_out, top_in + 8 * i) != 0),
                tag => panic!("the exe pushed tag {tag}"),
            })
            .collect()
    }

    fn arg(stk: &[u8]) -> Value {
        let (v, tag) = (word_at(stk, 0), word_at(stk, 4));
        match tag {
            0 => Value::Nil,
            1 => Value::Boolean(v != 0),
            2 => Value::LightUserData(LightUserData(v as usize as *mut std::ffi::c_void)),
            3 => Value::Number(f32::from_bits(v)),
            other => panic!("tag {other} is not built by these specs"),
        }
    }

    /// Run every case; `known_difference` is told the case's argument tag and the exe's values and answers whether the
    /// port is pinned to differ there (then the port must answer `port_for_difference`).
    pub fn run(file: &str, function: &str, name: &str, differs_on_handle: Option<Value>) {
        let v = support::load(file, function);
        let (sh, _host) = support::bare_host();
        let t: Table = sh.lua().globals().get("Human").expect("Human is installed");
        let f: Function = t.get(name).expect("the binding exists");
        for c in support::returned(&v) {
            let (l_in, stk_in) = (&c.inputs[0], &c.inputs[2]);
            let stk_base = word_at(l_in, 12);
            let exe = exe_values(word_at(&c.outputs[0], 0), l_in, &c.outputs[1], &c.outputs[2], stk_base);
            let out = f.call::<MultiValue>(MultiValue::from_vec(vec![arg(stk_in)])).expect("the binding runs").into_vec();
            assert_eq!(out.len(), exe.len(), "values returned, case {}", c.index);
            let is_handle = word_at(stk_in, 4) == 2;
            for (p, e) in out.iter().zip(&exe) {
                match (&differs_on_handle, is_handle) {
                    (Some(port_value), true) => {
                        // Known difference: the exe finds no entity and answers nil; the port's host cannot tell.
                        assert!(matches!(e, Value::Nil), "the exe answers nil for an unknown handle, case {}", c.index);
                        assert_eq!(format!("{p:?}"), format!("{port_value:?}"), "the pinned port answer, case {}", c.index);
                    }
                    _ => assert_eq!(format!("{p:?}"), format!("{e:?}"), "value, case {}", c.index),
                }
            }
            // A handle the exe pushes nothing for (ForceExitSeatNoSnap, SetPreemptiveRagdoll): the lengths agree above.
        }
    }
}

/// `0x005BDC00` `Human.IsSwimming`: a handle answers a boolean (false: the image's pool is empty), any other argument nil.
#[test]
fn fn_005bdc00_is_swimming() {
    human::run(include_str!("fn_vectors/005bdc00.vec"), "0x005bdc00", "IsSwimming", None);
}

/// `0x005BDD10` `Human.IsCarrying`: nil for a non-handle argument (compared); for a handle the exe finds no pool row and
/// answers nil where the port answers false (pinned: the host has no entity-exists query to tell them apart).
#[test]
fn fn_005bdd10_is_carrying_known_difference_on_handles() {
    human::run(include_str!("fn_vectors/005bdd10.vec"), "0x005bdd10", "IsCarrying", Some(mercs2_luac::rt::Value::Boolean(false)));
}

/// `0x005BDF00` `Human.IsGrappling`: as `IsCarrying`.
#[test]
fn fn_005bdf00_is_grappling_known_difference_on_handles() {
    human::run(include_str!("fn_vectors/005bdf00.vec"), "0x005bdf00", "IsGrappling", Some(mercs2_luac::rt::Value::Boolean(false)));
}

/// `0x005BD1E0` `Human.ForceExitSeatNoSnap`: nil for a non-handle argument, nothing for a handle.
#[test]
fn fn_005bd1e0_force_exit_seat_no_snap() {
    human::run(include_str!("fn_vectors/005bd1e0.vec"), "0x005bd1e0", "ForceExitSeatNoSnap", None);
}

/// `0x005BD9B0` `Human.SetPreemptiveRagdoll`: nil for a non-handle argument, nothing for a handle (the exe's store into
/// the component is not reached: its table is empty).
#[test]
fn fn_005bd9b0_set_preemptive_ragdoll_returns() {
    human::run(include_str!("fn_vectors/005bd9b0.vec"), "0x005bd9b0", "SetPreemptiveRagdoll", None);
}

/// `0x005BA430` `_GuiInternal.MinimapDelete`: a Minimap widget (`[widget+0x10] == 3`) is unlinked and deleted through its
/// destructor (the spec's recording stub is called once with the widget and 1); one nil for an absent / unknown id or
/// another widget type, which stay in place. Inputs of a case: L, ci, stk, objA, mgr, arr, vt, w1, w2; outputs: eax, L, stk,
/// calls (a count word, then the calls).
#[test]
fn fn_005ba430_minimap_delete() {
    let v = support::load(include_str!("fn_vectors/005ba430.vec"), "0x005ba430");
    let (sh, host) = bare_host();
    for c in support::returned(&v) {
        let (l_in, stk_in, mgr, w1, w2) = (&c.inputs[0], &c.inputs[2], &c.inputs[4], &c.inputs[7], &c.inputs[8]);
        let stk_base = word_at(l_in, 12);
        let table = Table3 { cap: word_at(mgr, 0x4C), blocks: [w1, w2] };
        let ids = build_tree(&host, &table, |_, _| {});
        let out = call(&sh, "MinimapDelete", lua_args(stk_in, 1, &ids));
        let exe = support::exe_pushes(word_at(&c.outputs[0], 0), l_in, &c.outputs[1], &c.outputs[2], stk_base);
        support::assert_pushes(&out, &exe, c.index);
        let exe_calls = word_at(&c.outputs[3], 0);
        let h = host.borrow();
        for id in 1..4i32 {
            if table.block(id).is_none() {
                continue;
            }
            let in_place = h.tree.get(ids[id as usize]).is_some();
            let is_target = word_at(stk_in, 4) == 2 && word_at(stk_in, 0) as i32 == id;
            // The exe deletes the widget the argument names, once; the other ids sharing its block name it too (id 3 is id 1's
            // block) and the port's tree is rebuilt per case with one widget per block.
            let block_deleted = exe_calls == 1 && table.block(word_at(stk_in, 0) as i32) == table.block(id);
            assert_eq!(!in_place, block_deleted, "widget for id {id} deleted, case {} (target {is_target})", c.index);
        }
    }
}

/// One Flash stick binding: `x_off`, `y_off` and `flag_off` are the widget words the exe stores (left `0x4A4`, `0x4A8`,
/// `0x4B4`; right `0x4AC`, `0x4B0`, `0x4B5`); the port queues `FlashRequest::Analog` instead. For every case: the pushed
/// values agree, the exe set its flag byte exactly when the port queued one request, and the queued numbers are the words
/// the exe stored. Inputs of a case: L, ci, stk, objA, mgr, arr, w1, w2; outputs: eax, L, stk, w1, w2.
fn run_analog(file: &str, function: &str, binding: &str, right: bool, offsets: (usize, usize, usize)) {
    let (x_off, y_off, flag_off) = offsets;
    let v = support::load(file, function);
    let (sh, host) = bare_host();
    for c in support::returned(&v) {
        let (l_in, stk_in, mgr, w1, w2) = (&c.inputs[0], &c.inputs[2], &c.inputs[4], &c.inputs[6], &c.inputs[7]);
        let stk_base = word_at(l_in, 12);
        let table = Table3 { cap: word_at(mgr, 0x4C), blocks: [w1, w2] };
        let ids = build_tree(&host, &table, |_, _| {});
        let out = call(&sh, binding, lua_args(stk_in, 3, &ids));
        let exe = support::exe_pushes(word_at(&c.outputs[0], 0), l_in, &c.outputs[1], &c.outputs[2], stk_base);
        support::assert_pushes(&out, &exe, c.index);
        assert_eq!(&c.outputs[4][..], w2, "the second block is never written, case {}", c.index);
        let queued = host.borrow_mut().tree.take_flash_requests();
        let exe_wrote = c.outputs[3][flag_off] != 0;
        assert_eq!(w1[flag_off], 0, "the spec starts with the flag clear");
        assert_eq!(queued.len(), usize::from(exe_wrote), "one request exactly when the exe stored, case {}", c.index);
        if let Some((_, req)) = queued.first() {
            match req {
                mercs2_ui::FlashRequest::Analog { right: r, x, y } => {
                    assert_eq!(*r, right, "stick, case {}", c.index);
                    assert_eq!(x.to_bits(), word_at(&c.outputs[3], x_off), "x word, case {}", c.index);
                    assert_eq!(y.to_bits(), word_at(&c.outputs[3], y_off), "y word, case {}", c.index);
                }
                _ => panic!("another request, case {}", c.index),
            }
        }
    }
}

/// `0x005BAD50` `_GuiInternal.SendFlashLeftAnalogInput`.
#[test]
fn fn_005bad50_send_flash_left_analog_input() {
    run_analog(include_str!("fn_vectors/005bad50.vec"), "0x005bad50", "SendFlashLeftAnalogInput", false, (0x4A4, 0x4A8, 0x4B4));
}

/// `0x005BAE70` `_GuiInternal.SendFlashRightAnalogInput`.
#[test]
fn fn_005bae70_send_flash_right_analog_input() {
    run_analog(include_str!("fn_vectors/005bae70.vec"), "0x005bae70", "SendFlashRightAnalogInput", true, (0x4AC, 0x4B0, 0x4B5));
}
