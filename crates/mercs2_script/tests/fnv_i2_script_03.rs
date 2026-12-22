//! Lane i2_script_03: the `_GuiInternal` widget bindings against the exe's own bytes. Each test reads the vectors file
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

    /// What the exe left on the stack: the count it returned and, when it pushed one nil, whether the slot at the old
    /// top holds a nil (tag 0). `top_in` is the offset of the old top in `stk`.
    pub fn exe_nil_result(eax: u32, l_in: &[u8], l_out: &[u8], stk_out: &[u8], stk_base: u32) -> Option<bool> {
        let top_in = word_at(l_in, 8).wrapping_sub(stk_base) as usize;
        let top_out = word_at(l_out, 8).wrapping_sub(stk_base) as usize;
        if eax == 0 {
            assert_eq!(top_out, top_in, "no value pushed");
            return None;
        }
        assert_eq!(eax, 1);
        assert_eq!(top_out, top_in + 8, "one value pushed");
        Some(word_at(stk_out, top_in + 4) == 0)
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

    /// One getter binding over a table of up to two widget blocks: for every case, the port tree is built with `fill`,
    /// the binding is called with the case's id and its values are compared with what the exe pushed. Inputs of a case:
    /// L, ci, stk, objA, mgr, arr, w1, w2; outputs: eax, L, stk.
    pub fn run_getter(file: &str, function: &str, binding: &str, fill: impl FnMut(&mut mercs2_ui::Widget, &[u8]) + Copy) {
        let v = load(file, function);
        let (sh, host) = bare_host();
        for c in returned(&v) {
            let (l_in, stk_in, mgr, w1, w2) = (&c.inputs[0], &c.inputs[2], &c.inputs[4], &c.inputs[6], &c.inputs[7]);
            let stk_base = word_at(l_in, 12);
            let table = Table3 { cap: word_at(mgr, 0x4C), blocks: [w1, w2] };
            let ids = build_tree(&host, &table, fill);
            let out = call(&sh, binding, lua_args(stk_in, 1, &ids));
            let exe = exe_pushes(word_at(&c.outputs[0], 0), l_in, &c.outputs[1], &c.outputs[2], stk_base);
            assert_pushes(&out, &exe, c.index);
        }
    }
}

use support::{bare_host, build_tree, call, lua_args, word_at, Table3};

/// `0x005B7420` (`FUN_005b7420`, 406 bytes), `_GuiInternal.SetImageTextureCoordinates`: the id, then four numbers that
/// replace the Image's `+0x140..+0x14C` one by one (an unread argument keeps its coordinate); nothing returned, or one nil
/// for an absent / unknown id or a widget that is not an Image. Inputs of a case: L, ci, stk, objA, mgr, arr, w1, w2;
/// outputs: eax, L, stk, w1, w2.
#[test]
fn fn_005b7420_set_image_texture_coordinates() {
    let text = include_str!("fn_vectors/005b7420.vec");
    let v = support::load(text, "0x005b7420");
    let (sh, host) = bare_host();
    for c in support::returned(&v) {
        let (l_in, stk_in, mgr, w1, w2) = (&c.inputs[0], &c.inputs[2], &c.inputs[4], &c.inputs[6], &c.inputs[7]);
        let stk_base = word_at(l_in, 12);
        let table = Table3 { cap: word_at(mgr, 0x4C), blocks: [w1, w2] };
        let ids = build_tree(&host, &table, |w, b| {
            if let Some(i) = w.image.as_mut() {
                i.tex_coords = [0x140, 0x144, 0x148, 0x14C].map(|o| f32::from_bits(word_at(b, o)));
            }
        });
        let args = lua_args(stk_in, 5, &ids);
        let out = call(&sh, "SetImageTextureCoordinates", args);
        let nil = support::exe_nil_result(word_at(&c.outputs[0], 0), l_in, &c.outputs[1], &c.outputs[2], stk_base);
        match nil {
            Some(true) => assert!(matches!(out.as_slice(), [mercs2_luac::rt::Value::Nil]), "one nil, case {}", c.index),
            Some(false) => panic!("the exe pushed something other than nil, case {}", c.index),
            None => assert!(out.is_empty(), "no values, case {}", c.index),
        }
        // The exe's widget blocks after the call, against the port's widgets: every coordinate word.
        let exe_out = &c.outputs[3];
        for id in 1..4i32 {
            let Some(b) = table.block(id) else { continue };
            if b != 0 || id == 3 {
                continue;
            }
            let h = host.borrow();
            let w = h.tree.get(ids[id as usize]).expect("the port widget");
            if let Some(i) = w.image.as_ref() {
                for (n, off) in [0x140usize, 0x144, 0x148, 0x14C].into_iter().enumerate() {
                    assert_eq!(i.tex_coords[n].to_bits(), word_at(exe_out, off), "coordinate {n}, case {}", c.index);
                }
            } else {
                for off in [0x140usize, 0x144, 0x148, 0x14C] {
                    assert_eq!(word_at(exe_out, off), word_at(w1, off), "an unchanged non-Image block, case {}", c.index);
                }
            }
        }
        assert_eq!(&c.outputs[4][..], w2, "the second block is never written, case {}", c.index);
    }
}

/// `0x005B75C0` (`FUN_005b75c0`, 188 bytes), `_GuiInternal.GetImageTextureCoordinates`: the four floats at
/// `+0x140..+0x14C` of an Image widget as four numbers; one nil for an absent / unknown id or another widget type.
#[test]
fn fn_005b75c0_get_image_texture_coordinates() {
    support::run_getter(include_str!("fn_vectors/005b75c0.vec"), "0x005b75c0", "GetImageTextureCoordinates", |w, b| {
        if let Some(i) = w.image.as_mut() {
            i.tex_coords = [0x140, 0x144, 0x148, 0x14C].map(|o| f32::from_bits(word_at(b, o)));
        }
    });
}

/// `0x005B86D0` (`FUN_005b86d0`, 189 bytes), `_GuiInternal.GetTextScale`: the float at `+0x144` of a Text widget as a
/// number; one nil otherwise.
#[test]
fn fn_005b86d0_get_text_scale() {
    support::run_getter(include_str!("fn_vectors/005b86d0.vec"), "0x005b86d0", "GetTextScale", |w, b| {
        if let Some(t) = w.text.as_mut() {
            t.scale = f32::from_bits(word_at(b, 0x144));
        }
    });
}

/// `0x005BA930` (`FUN_005ba930`, 189 bytes), `_GuiInternal.GetFlashPlaySpeed`: the float at `+0x1D0` of a Flash widget
/// as a number; one nil otherwise.
#[test]
fn fn_005ba930_get_flash_play_speed() {
    support::run_getter(include_str!("fn_vectors/005ba930.vec"), "0x005ba930", "GetFlashPlaySpeed", |w, b| {
        if let Some(f) = w.flash.as_mut() {
            f.play_speed = f32::from_bits(word_at(b, 0x1D0));
        }
    });
}

/// `0x005BA850` (`FUN_005ba850`, 217 bytes), `_GuiInternal.SetFlashPlaySpeed`: the number argument 2 into `+0x1D0` of a
/// Flash widget (nothing returned); one nil for an absent / unknown id, another widget type or an unread number.
/// Inputs of a case: L, ci, stk, objA, mgr, arr, w1, w2; outputs: eax, L, stk, w1, w2.
#[test]
fn fn_005ba850_set_flash_play_speed() {
    let v = support::load(include_str!("fn_vectors/005ba850.vec"), "0x005ba850");
    let (sh, host) = bare_host();
    for c in support::returned(&v) {
        let (l_in, stk_in, mgr, w1, w2) = (&c.inputs[0], &c.inputs[2], &c.inputs[4], &c.inputs[6], &c.inputs[7]);
        let stk_base = word_at(l_in, 12);
        let table = Table3 { cap: word_at(mgr, 0x4C), blocks: [w1, w2] };
        let ids = build_tree(&host, &table, |w, b| {
            if let Some(f) = w.flash.as_mut() {
                f.play_speed = f32::from_bits(word_at(b, 0x1D0));
            }
        });
        let out = call(&sh, "SetFlashPlaySpeed", lua_args(stk_in, 2, &ids));
        let exe = support::exe_pushes(word_at(&c.outputs[0], 0), l_in, &c.outputs[1], &c.outputs[2], stk_base);
        support::assert_pushes(&out, &exe, c.index);
        let h = host.borrow();
        for (block, exe_out, id) in [(0usize, &c.outputs[3], if table.block(1).is_some() { ids[1] } else { ids[3] }), (1, &c.outputs[4], ids[2])] {
            if table.block(if block == 0 { 1 } else { 2 }).is_none() && table.block(3).is_none() {
                continue;
            }
            if let Some(f) = h.tree.get(id).and_then(|w| w.flash.as_ref()) {
                assert_eq!(f.play_speed.to_bits(), word_at(exe_out, 0x1D0), "the play speed stored, case {}", c.index);
            }
        }
        assert_eq!(&c.outputs[4][..], w2, "the second block is never written, case {}", c.index);
    }
}

/// `0x005B85F0` (`FUN_005b85f0`, 216 bytes), `_GuiInternal.SetTextScale`: the number argument 2 into `+0x144` of a Text
/// widget unless equal to the stored one (nothing returned); one nil for an absent / unknown id, another widget type or
/// an unread number. Only the scale word and the returned values are compared: the exe's `+0x13E`/`+0x13F` flags and its
/// call of the re-layout `0x627C90` have no port state (the binding logs `[unported] 0x00627C90`).
#[test]
fn fn_005b85f0_set_text_scale_value_and_returns() {
    let v = support::load(include_str!("fn_vectors/005b85f0.vec"), "0x005b85f0");
    let (sh, host) = bare_host();
    for c in support::returned(&v) {
        let (l_in, stk_in, mgr, w1, w2) = (&c.inputs[0], &c.inputs[2], &c.inputs[4], &c.inputs[6], &c.inputs[7]);
        let stk_base = word_at(l_in, 12);
        let table = Table3 { cap: word_at(mgr, 0x4C), blocks: [w1, w2] };
        let ids = build_tree(&host, &table, |w, b| {
            if let Some(t) = w.text.as_mut() {
                t.scale = f32::from_bits(word_at(b, 0x144));
            }
        });
        let out = call(&sh, "SetTextScale", lua_args(stk_in, 2, &ids));
        let exe = support::exe_pushes(word_at(&c.outputs[0], 0), l_in, &c.outputs[1], &c.outputs[2], stk_base);
        support::assert_pushes(&out, &exe, c.index);
        let h = host.borrow();
        let id = if table.block(1).is_some() { ids[1] } else { ids[3] };
        if table.block(1).is_some() || table.block(3).is_some() {
            if let Some(t) = h.tree.get(id).and_then(|w| w.text.as_ref()) {
                assert_eq!(t.scale.to_bits(), word_at(&c.outputs[3], 0x144), "the scale stored, case {}", c.index);
            }
        }
        assert_eq!(&c.outputs[4][..], w2, "the second block is never written, case {}", c.index);
    }
}
