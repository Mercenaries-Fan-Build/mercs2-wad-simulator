//! Job script_filter: the ObjectFilter against the exe's own bytes. Each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one exe function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and calls
//! the port's item: the object set, the label compiler and token walk of `mercs2_core::object_filter`, and the
//! `ObjectFilter` cfuncs through the script host's Lua VM.
//!
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --dump
//! <20261021_chris-jacobs-mid-mission.dmp> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case of the file, all of which returned.
    pub fn all_returned(v: &Vectors) -> Vec<&Case> {
        assert!(!v.cases.is_empty(), "the vectors file has cases");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every case must return");
        v.cases.iter().collect()
    }

    /// The little-endian word at byte `off` of a captured block.
    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }

    /// The recorded calls of a row, as `(stub index, argument words, the bytes behind the pointer arguments)`;
    /// `bytes[i]` lists stub `i`'s arguments, each with the count of bytes recorded behind it.
    pub fn calls(block: &[u8], bytes: &[&[usize]]) -> Vec<(u32, Vec<u32>, Vec<Vec<u8>>)> {
        let count = word_at(block, 0) as usize;
        assert!(count <= 16, "the functions here make few calls");
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..count {
            let stub = word_at(block, at);
            at += 8;
            let (mut words, mut data) = (Vec::new(), Vec::new());
            for &n in bytes[stub as usize] {
                words.push(word_at(block, at));
                at += 4;
                data.push(block[at..at + n].to_vec());
                at += n;
            }
            out.push((stub, words, data));
        }
        assert_eq!(at, block.len(), "the recorded calls' layout");
        out
    }
}

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use mercs2_core::object_filter::{compile_labels, eval_label_tokens, label_text, label_tokens, LabelToken, ObjectFilter};
use mercs2_core::ObjectFilterRegistry;
use mercs2_formats::fn_vectors::Case;
use mercs2_formats::hash::pandemic_hash_m2_bytes;
use mercs2_player::PlayerWorld;
use mercs2_script::{EngineHost, ScriptHost, SharedHost};
use support::{all_returned, calls, load, word_at};

// ===== the label compiler and the token walk =====

#[test]
fn fn_005f8b00_label_compiler() {
    let v = load(include_str!("fn_vectors/005f8b00.vec"), "0x005f8b00");
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 46);
    for c in cases {
        let (begin, len, text) = (c.input_u32(1), c.input_u32(2) as usize, &c.inputs[3]);
        assert!(len < text.len(), "case {}: the text is inside its buffer", c.index);
        let exe: Vec<(usize, isize)> = calls(&c.outputs[0], &[&[0, 0]])
            .iter()
            .map(|(_, w, _)| (w[0].wrapping_sub(begin) as usize, w[1] as i32 as isize))
            .collect();
        assert_eq!(compile_labels(&text[..len]), exe, "case {}: {:?}", c.index, String::from_utf8_lossy(&text[..len]));
    }
}

/// The hash the exe stores for the span `[0, len)` of `text`: 0 for an empty one.
fn token_hash(text: &[u8], len: usize) -> u32 {
    let cut = label_text(text, 0, len as isize);
    if cut.is_empty() {
        0
    } else {
        pandemic_hash_m2_bytes(cut)
    }
}

#[test]
fn fn_005f7910_one_label_hash() {
    let mut rows = 0;
    for (file, len) in [(include_str!("fn_vectors/005f7910.vec"), 16), (include_str!("fn_vectors/005f7910_long.vec"), 300)] {
        let v = load(file, "0x005f7910");
        for c in all_returned(&v) {
            let text = &c.inputs[2];
            assert_eq!(token_hash(text, len), c.output_u32(0), "case {}: {:?}", c.index, String::from_utf8_lossy(text));
            rows += 1;
        }
    }
    assert_eq!(rows, 9);
}

#[test]
fn fn_005f8e50_token_walk() {
    let v = load(include_str!("fn_vectors/005f8e50.vec"), "0x005f8e50");
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 35);
    for c in cases {
        let (n, negate) = (c.input_u32(2) as i32, c.input_u32(4) as u8 != 0);
        let exe = c.output_u32(0) as u8 != 0;
        if n < 1 {
            // An object without a label: the walk is not entered (`ObjectFilter::matches` says why).
            assert!(!exe, "case {}", c.index);
            continue;
        }
        assert!(n <= 4, "case {}: the label buffer holds four", c.index);
        let labels: HashSet<String> = (0..n as usize).map(|i| format!("{:08x}", word_at(&c.inputs[6], 4 * i))).collect();
        let mut tokens: Vec<LabelToken> = (0..8)
            .map(|i| match word_at(&c.inputs[7], 4 * i) {
                0x2817_EA45 => LabelToken::And,
                0x49FE_8F3D => LabelToken::Or,
                0x85C3_2EB2 => LabelToken::Not,
                hash => LabelToken::Label(format!("{hash:08x}")),
            })
            .collect();
        // The port's walk starts un-negated: a row entered negated is the same stream with its leading `!` flipped.
        if negate {
            if tokens[0] == LabelToken::Not {
                tokens.remove(0);
            } else {
                tokens.insert(0, LabelToken::Not);
            }
        }
        assert_eq!(eval_label_tokens(&tokens, &|l: &str| labels.contains(l)), exe, "case {}", c.index);
    }
}

// ===== the object set =====

/// The filter whose object set holds what the case's struct (`inputs[obj]`) and guid array (`inputs[arr]`) hold.
fn set_of(obj: &[u8], arr: &[u8]) -> ObjectFilter {
    let count = (obj[0x1E] & 0x1F) as usize;
    assert!(4 * count <= arr.len(), "the set fits its array");
    let mask = word_at(obj, 4);
    let mut f = ObjectFilter::new();
    for i in 0..count {
        f.add(u64::from(word_at(arr, 4 * i)), mask & (1 << i) == 0);
    }
    f
}

/// The port's set as `(guid, exclude)` in order.
fn entries(f: &ObjectFilter) -> Vec<(u64, bool)> {
    (0..).map_while(|i| f.entry(i, 0, |_| None)).collect()
}

/// The exe's set after a call, from the struct and the array it wrote.
fn exe_entries(obj: &[u8], arr: &[u8]) -> Vec<(u64, bool)> {
    let count = (obj[0x1E] & 0x1F) as usize;
    assert!(4 * count <= arr.len(), "the set fits its array");
    let mask = word_at(obj, 4);
    (0..count).map(|i| (u64::from(word_at(arr, 4 * i)), mask & (1 << i) == 0)).collect()
}

#[test]
fn fn_006024f0_remove_is_a_swap_remove() {
    let v = load(include_str!("fn_vectors/006024f0.vec"), "0x006024f0");
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 12);
    for c in cases {
        let mut f = set_of(&c.inputs[0], &c.inputs[2]);
        f.remove(u64::from(c.input_u32(1)));
        assert_eq!(entries(&f), exe_entries(&c.outputs[0], &c.outputs[1]), "case {}", c.index);
    }
}

#[test]
fn fn_005f8480_add_rewrites_in_place_or_appends() {
    let v = load(include_str!("fn_vectors/005f8480.vec"), "0x005f8480");
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 10);
    for c in cases {
        let mut f = set_of(&c.inputs[0], &c.inputs[3]);
        f.add(u64::from(c.input_u32(1)), c.input_u32(2) as u8 != 0);
        assert_eq!(entries(&f), exe_entries(&c.outputs[0], &c.outputs[1]), "case {}", c.index);
    }
}

#[test]
fn fn_005f86a0_iterator_goes_on_with_the_players() {
    let v = load(include_str!("fn_vectors/005f86a0.vec"), "0x005f86a0");
    let cases = all_returned(&v);
    assert_eq!(cases.len(), 11);
    for c in cases {
        let f = set_of(&c.inputs[0], &c.inputs[3]);
        let max = word_at(&c.inputs[4], 0) as usize;
        assert!(max <= 2, "case {}: the specs give at most two players", c.index);
        let asked = RefCell::new(Vec::new());
        // Every player is the spec's one record, character 0x40001234.
        let got = f.entry(c.input_u32(1) as usize, max, |i| {
            asked.borrow_mut().push(i);
            Some(0x4000_1234)
        });
        assert_eq!(got.map_or(0, |(g, _)| g as u32), c.output_u32(0), "case {}", c.index);
        if let Some((_, exclude)) = got {
            assert_eq!(u8::from(exclude), c.outputs[1][0], "case {}: the exclude byte", c.index);
        }
        // The exe asks for the one player of the index past the count; the port must have asked for it too.
        for (_, words, _) in calls(&c.outputs[2], &[&[0]]) {
            assert!(asked.borrow().contains(&(words[0] as usize)), "case {}: player {}", c.index, words[0]);
        }
    }
}

/// `0x02474020` asks for the player of the index past the count, so a player without a character ends the list
/// (`GetObjects` stops at the first 0): the next player's character is not listed. The vectors give every player one
/// record and cannot see this.
#[test]
fn player_entries_stop_at_the_first_player_without_a_character() {
    let entries = |held: [u64; 2]| mercs2_core::object_filter::player_entries(2, |i| Some(held[i]));
    assert_eq!(entries([7, 8]), [7, 8]);
    assert_eq!(entries([0, 8]), Vec::<u64>::new());
    assert_eq!(entries([7, 0]), [7]);
    assert_eq!(mercs2_core::object_filter::player_entries(2, |i| (i == 1).then_some(8)), Vec::<u64>::new());
}

#[test]
fn fn_005f8390_set_then_labels() {
    let mut rows = 0;
    for (file, label_answer) in
        [(include_str!("fn_vectors/005f8390.vec"), true), (include_str!("fn_vectors/005f8390_no.vec"), false)]
    {
        let v = load(file, "0x005f8390");
        for c in all_returned(&v) {
            let (obj, guid) = (&c.inputs[0], c.input_u32(1));
            let mut f = set_of(obj, &c.inputs[2]);
            // The exe holds an expression as a token count and array, or as one inline hash (flag bit 0).
            let inline = obj[0x22] & 1 != 0;
            if word_at(obj, 8) != 0 && (inline || obj[0x1F] & 0x1F != 0) {
                f.expr = "L".to_string();
            }
            let asked = RefCell::new(false);
            let got = f.matches(u64::from(guid), |_| {
                *asked.borrow_mut() = true;
                label_answer
            });
            assert_eq!(got, c.output_u32(0) as u8 != 0, "case {} (labels say {label_answer})", c.index);
            let exe_asked = calls(&c.outputs[1], &[&[0], &[0]]).iter().any(|(stub, _, _)| *stub == 1);
            assert_eq!(*asked.borrow(), exe_asked, "case {}: whether the labels are read", c.index);
            rows += 1;
        }
    }
    assert_eq!(rows, 19);
}

// ===== the cfuncs =====

/// What a test host was asked to do.
type Log = Rc<RefCell<Vec<(&'static str, u64, u64, String)>>>;

/// A host over the port's own filter registry that records the calls, with a label set and a one-player world.
struct TestHost {
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
    world: Rc<RefCell<PlayerWorld>>,
    filters: ObjectFilterRegistry,
    labels: Vec<(u64, &'static str)>,
    eval_answer: Option<bool>,
    log: Log,
}

impl EngineHost for TestHost {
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
        self.log.borrow_mut().push(("set_filter", handle, 0, expr.to_string()));
        if let Some(f) = self.filters.get_mut(handle) {
            f.expr = expr.to_string();
        }
    }
    fn object_filter_add(&mut self, handle: u64, guid: u64, exclude: bool) {
        self.log.borrow_mut().push(("add", handle, guid, exclude.to_string()));
        if let Some(f) = self.filters.get_mut(handle) {
            f.add(guid, exclude);
        }
    }
    fn object_filter_remove(&mut self, handle: u64, guid: u64) {
        self.log.borrow_mut().push(("remove", handle, guid, String::new()));
        if let Some(f) = self.filters.get_mut(handle) {
            f.remove(guid);
        }
    }
    fn object_filter_clear(&mut self, handle: u64) {
        self.log.borrow_mut().push(("clear", handle, 0, String::new()));
        if let Some(f) = self.filters.get_mut(handle) {
            f.clear_objects();
        }
    }
    fn object_filter_objects(&self, handle: u64) -> Vec<u64> {
        self.filters.get(handle).map(|f| f.include.clone()).unwrap_or_default()
    }
    fn object_filter_coop_player_guid(&self, handle: u64) -> Option<u64> {
        self.filters.get(handle).and_then(|f| f.coop_player_guid())
    }
    fn object_filter_eval(&self, handle: u64, guid: u64) -> bool {
        self.log.borrow_mut().push(("eval", handle, guid, String::new()));
        if let Some(answer) = self.eval_answer {
            return answer;
        }
        self.filters.get(handle).is_some_and(|f| {
            f.matches(guid, |label| self.labels.iter().any(|&(g, l)| g == guid && l.eq_ignore_ascii_case(label)))
        })
    }
    fn object_filter_gc(&mut self, handle: u64) {
        self.log.borrow_mut().push(("gc", handle, 0, String::new()));
        self.filters.remove(handle);
    }
}

/// The character of the one player.
const HERO: u64 = 0x4000_0077;

/// A script host over [`TestHost`]. `P` and `Q` are the handles the cfunc vectors pass (`0x1234`, `0x5678`), `HERO` the
/// player's character, `A`, `B`, `C`, `D` plain objects.
fn host(labels: Vec<(u64, &'static str)>, eval_answer: Option<bool>) -> (ScriptHost, Log) {
    let mut world = PlayerWorld::single_player(0x4000_1234);
    world.roster.get_mut(0).expect("player 0").character = HERO;
    let log = Log::default();
    let host: SharedHost = Rc::new(RefCell::new(TestHost {
        guids: Rc::default(),
        world: Rc::new(RefCell::new(world)),
        filters: ObjectFilterRegistry::new(),
        labels,
        eval_answer,
        log: log.clone(),
    }));
    let sh = ScriptHost::bare().expect("bare host");
    sh.register_engine_reported(host).expect("register engine");
    for (name, guid) in [("P", 0x1234), ("Q", 0x5678), ("HERO", HERO), ("A", 0xA), ("B", 0xB), ("C", 0xC), ("D", 0xD)] {
        let make = sh.lua().create_function(move |_, ()| Ok(mercs2_script::Guid::from(guid))).expect("function");
        sh.lua().globals().set("MAKE", make).expect("global");
        sh.exec(&format!("{name} = MAKE()"), "setup").expect("handle");
    }
    (sh, log)
}

/// The Lua source of the argument in slot `i` of a case's stack (`inputs[2]`, the first argument at `+0x40`). A light
/// userdata is `Q` for the word `0x5678` and `P` otherwise; a string is the specs' one text.
fn lua_arg(c: &Case, i: usize) -> &'static str {
    let (value, tag) = (word_at(&c.inputs[2], 0x40 + 8 * i), word_at(&c.inputs[2], 0x44 + 8 * i));
    match tag {
        0 => "nil",
        1 if value != 0 => "true",
        1 => "false",
        2 if value == 0x5678 => "Q",
        2 => "P",
        3 => "1.5",
        4 => "'Aone'",
        _ => "{}",
    }
}

/// The number of arguments on the exe's stack: `(top - base) / 8` of the `lua_State` in `inputs[0]`.
fn arg_count(c: &Case) -> usize {
    let n = (word_at(&c.inputs[0], 8) - word_at(&c.inputs[0], 12)) as usize / 8;
    assert!(n <= 3, "case {}: the specs give at most three arguments", c.index);
    n
}

/// What the exe pushed, as the port call's `count:first` must read: outputs `eax`, `L`, `stk`.
fn pushed(c: &Case) -> String {
    let (top_in, top_out) = (word_at(&c.inputs[0], 8), word_at(&c.outputs[1], 8));
    let count = word_at(&c.outputs[0], 0);
    assert_eq!(top_out, top_in + 8 * count, "case {}: the stack top", c.index);
    if count == 0 {
        return "0:nil".to_string();
    }
    assert_eq!(count, 1, "case {}: one value", c.index);
    let at = (top_in - word_at(&c.inputs[0], 12)) as usize + 0x40;
    match (word_at(&c.outputs[2], at), word_at(&c.outputs[2], at + 4)) {
        (_, 0) => "1:nil".to_string(),
        (value, 1) => format!("1:{}", value & 0xFF != 0),
        other => panic!("case {}: an answer of an unexpected tag {other:?}", c.index),
    }
}

/// Call `ObjectFilter.<name>` on the port with the case's arguments and check it answers what the exe pushed; the calls
/// the port made on the host come back.
fn run_cfunc(c: &Case, name: &str, eval_answer: bool) -> Vec<(&'static str, u64, u64, String)> {
    let (sh, log) = host(Vec::new(), Some(eval_answer));
    let args: Vec<&str> = (0..arg_count(c)).map(|i| lua_arg(c, i)).collect();
    let call = format!("ObjectFilter.{name}({})", args.join(","));
    let got: String = sh
        .eval(&format!("local function f(...) return select('#', ...) .. ':' .. tostring((...)) end return f({call})"))
        .unwrap_or_else(|e| panic!("case {}: {call}: {e}", c.index));
    assert_eq!(got, pushed(c), "case {}: {call}", c.index);
    let made = log.borrow().clone();
    made
}

/// The rows of a vectors file of a cfunc with one stubbed primitive: the port answers as the exe does and makes the
/// calls `expected` reads from the exe's recorded ones. Returns the count of rows that called.
fn cfunc_rows(
    text: &str,
    function: &str,
    name: &str,
    eval_answer: bool,
    arity: &[&[usize]],
    expected: impl Fn(&[u32], &[Vec<u8>]) -> (&'static str, u64, u64, String),
) -> (usize, usize) {
    let v = load(text, function);
    let cases = all_returned(&v);
    let mut called = 0;
    for c in &cases {
        let exe: Vec<_> = calls(&c.outputs[3], arity).iter().map(|(_, w, d)| expected(w, d)).collect();
        called += usize::from(!exe.is_empty());
        assert_eq!(run_cfunc(c, name, eval_answer), exe, "case {}", c.index);
    }
    (cases.len(), called)
}

fn add_call(w: &[u32], _: &[Vec<u8>]) -> (&'static str, u64, u64, String) {
    ("add", u64::from(w[0]), u64::from(w[1]), (w[2] as u8 != 0).to_string())
}

#[test]
fn fn_005f72e0_use_players_adds_the_any_character_sentinel() {
    let arity: &[&[usize]] = &[&[0, 0, 0]];
    let a = cfunc_rows(include_str!("fn_vectors/005f72e0.vec"), "0x005f72e0", "UsePlayers", true, arity, add_call);
    let b = cfunc_rows(include_str!("fn_vectors/005f72e0_n1.vec"), "0x005f72e0", "UsePlayers", true, arity, add_call);
    assert_eq!((a, b), ((7, 3), (3, 1)));
}

#[test]
fn fn_005f6ef0_add_object() {
    let arity: &[&[usize]] = &[&[0, 0, 0]];
    let a = cfunc_rows(include_str!("fn_vectors/005f6ef0.vec"), "0x005f6ef0", "AddObject", true, arity, add_call);
    let b = cfunc_rows(include_str!("fn_vectors/005f6ef0_n2.vec"), "0x005f6ef0", "AddObject", true, arity, add_call);
    assert_eq!((a, b), ((10, 5), (3, 1)));
}

#[test]
fn fn_005f7020_remove_object() {
    let v = cfunc_rows(include_str!("fn_vectors/005f7020.vec"), "0x005f7020", "RemoveObject", true, &[&[0, 0]], |w, _| {
        ("remove", u64::from(w[0]), u64::from(w[1]), String::new())
    });
    assert_eq!(v, (6, 1));
}

#[test]
fn fn_005f76e0_eval() {
    let call = |w: &[u32], _: &[Vec<u8>]| ("eval", u64::from(w[0]), u64::from(w[1]), String::new());
    let a = cfunc_rows(include_str!("fn_vectors/005f76e0.vec"), "0x005f76e0", "Eval", true, &[&[0, 0]], call);
    let b = cfunc_rows(include_str!("fn_vectors/005f76e0_no.vec"), "0x005f76e0", "Eval", false, &[&[0, 0]], call);
    assert_eq!((a, b), ((5, 1), (2, 1)));
}

#[test]
fn fn_005f6c90_gc() {
    let v = cfunc_rows(include_str!("fn_vectors/005f6c90.vec"), "0x005f6c90", "_GC", true, &[&[0]], |w, _| {
        ("gc", u64::from(w[0]), 0, String::new())
    });
    assert_eq!(v, (5, 1));
}

#[test]
fn fn_005f6d70_set_filter() {
    let text = |w: &[u32], d: &[Vec<u8>]| {
        let end = d[1].iter().position(|&b| b == 0).expect("the text ends");
        ("set_filter", u64::from(w[0]), 0, String::from_utf8(d[1][..end].to_vec()).expect("text"))
    };
    let a = cfunc_rows(include_str!("fn_vectors/005f6d70.vec"), "0x005f6d70", "SetFilter", true, &[&[0, 8]], text);
    let b = cfunc_rows(include_str!("fn_vectors/005f6d70_n1.vec"), "0x005f6d70", "SetFilter", true, &[&[0, 0]], text);
    assert_eq!((a, b), ((6, 1), (1, 0)));
}

/// `ClearObjects`, `ClearFilter` and `Copy`: the exe's answer only; what the port calls on the host is checked by hand.
#[test]
fn fn_005f7250_005f6e30_005f6d10_clear_and_copy_answers() {
    for (text, function, name, rows) in [
        (include_str!("fn_vectors/005f7250.vec"), "0x005f7250", "ClearObjects", 3),
        (include_str!("fn_vectors/005f6e30.vec"), "0x005f6e30", "ClearFilter", 3),
        (include_str!("fn_vectors/005f6d10.vec"), "0x005f6d10", "Copy", 4),
    ] {
        let v = load(text, function);
        let cases = all_returned(&v);
        assert_eq!(cases.len(), rows);
        for c in cases {
            let made = run_cfunc(c, name, true);
            let cleared = pushed(c) == "1:true";
            let want = match (name, cleared) {
                ("ClearObjects", true) => vec![("clear", 0x1234, 0, String::new())],
                ("ClearFilter", true) => vec![("set_filter", 0x1234, 0, String::new())],
                _ => Vec::new(),
            };
            assert_eq!(made, want, "case {} {name}", c.index);
        }
    }
}

// ===== through the VM: what shipped scripts see =====

/// The sequence `expr` evaluates to, as handle names joined by spaces.
fn names(sh: &ScriptHost, expr: &str) -> String {
    sh.eval(&format!(
        "local n = {{[P]='P', [Q]='Q', [HERO]='HERO', [A]='A', [B]='B', [C]='C', [D]='D', [Player_any]='ANY'}} \
         local out = {{}} for _, g in ipairs({expr}) do out[#out + 1] = n[g] or '?' end return table.concat(out, ' ')"
    ))
    .unwrap_or_else(|e| panic!("{expr}: {e}"))
}

fn with_any(sh: &ScriptHost) {
    let make = sh.lua().create_function(|_, ()| Ok(mercs2_script::Guid::from(0xF000_0000_u64))).expect("function");
    sh.lua().globals().set("MAKE", make).expect("global");
    sh.exec("Player_any = MAKE()", "setup").expect("handle");
}

/// `mrxtaskjob.lua:318` removes a target and reads the list again: the last entry has moved into the hole.
#[test]
fn remove_object_reorders_get_objects() {
    let (sh, _) = host(Vec::new(), None);
    with_any(&sh);
    sh.exec("f = ObjectFilter.Create() for _, g in ipairs({A, B, C, D}) do ObjectFilter.AddObject(f, g, false) end", "t")
        .unwrap();
    assert_eq!(names(&sh, "ObjectFilter.GetObjects(f, false)"), "A B C D");
    sh.exec("ObjectFilter.RemoveObject(f, A)", "t").unwrap();
    assert_eq!(names(&sh, "ObjectFilter.GetObjects(f, false)"), "D B C");
    // A re-added guid keeps its place; only its bit changes.
    sh.exec("ObjectFilter.AddObject(f, B, true) ObjectFilter.AddObject(f, A, false)", "t").unwrap();
    assert_eq!(names(&sh, "ObjectFilter.GetObjects(f, nil)"), "D C A");
}

/// `UsePlayers(f, nil)` (`mrxtaskobjective.lua:22`) leaves the players out; `UsePlayers(f, true)` puts the sentinel in
/// the set, `GetObjects` then lists it and the players' characters, and `RemoveObject` of it (`mrxtaskjob.lua:287`)
/// takes both out.
#[test]
fn use_players_is_the_sentinel_in_the_object_set() {
    let (sh, _) = host(Vec::new(), None);
    with_any(&sh);
    sh.exec("f = ObjectFilter.Create() ObjectFilter.UsePlayers(f, nil) ObjectFilter.AddObject(f, A, false)", "t").unwrap();
    assert_eq!(names(&sh, "ObjectFilter.GetObjects(f, false)"), "A");
    assert!(sh.eval::<bool>("return ObjectFilter.GetCoopPlayerGuid(f) == nil").unwrap());
    sh.exec("ObjectFilter.UsePlayers(f, true) ObjectFilter.UsePlayers(f, false)", "t").unwrap();
    assert_eq!(names(&sh, "ObjectFilter.GetObjects(f, false)"), "A ANY HERO");
    assert!(sh.eval::<bool>("return ObjectFilter.GetCoopPlayerGuid(f) == Player_any").unwrap());
    sh.exec("g = ObjectFilter.Copy(f) ObjectFilter.RemoveObject(g, Player_any)", "t").unwrap();
    assert_eq!(names(&sh, "ObjectFilter.GetObjects(g, false)"), "A");
    assert_eq!(names(&sh, "ObjectFilter.GetObjects(f, false)"), "A ANY HERO");
}

/// The bad-argument answers: one nil, never an error. A copy of a handle that is no filter is nil too.
#[test]
fn bad_arguments_answer_nil() {
    let (sh, _) = host(Vec::new(), None);
    for call in [
        "ObjectFilter.Copy(nil)",
        "ObjectFilter.Copy(A)",
        "ObjectFilter.SetFilter(nil, 'x')",
        "ObjectFilter.SetFilter(A, nil)",
        "ObjectFilter.GetObjects(nil, false)",
        "ObjectFilter.UsePlayers(nil)",
        "ObjectFilter.RemoveObject(A, nil)",
        "ObjectFilter.Eval(nil, A)",
        "ObjectFilter.GetCoopPlayerGuid(nil)",
    ] {
        let got: String = sh
            .eval(&format!("local function f(...) return select('#', ...) .. ':' .. tostring((...)) end return f({call})"))
            .unwrap_or_else(|e| panic!("{call}: {e}"));
        assert_eq!(got, "1:nil", "{call}");
    }
}

/// Shipped expressions on the evaluator: `oilcon002.lua`'s label with a space, `mrxharmstrike.lua`'s with parentheses,
/// `friendlygate.lua`'s and `wiftutorialtank.lua`'s.
#[test]
fn shipped_label_expressions_evaluate() {
    for (expr, labels, want) in [
        ("Listening Post", vec!["Listening Post"], true),
        ("Listening Post", vec!["Listening", "Post"], false),
        ("AA (Medium)", vec!["aa (medium)"], true),
        ("Hero||(China&&Vehicle)", vec!["China", "Vehicle"], true),
        ("Hero||(China&&Vehicle)", vec!["China"], false),
        ("Allied && Helicopter", vec!["Allied", "Helicopter"], true),
        ("Tank && !APC", vec!["Tank"], true),
        ("Tank && !APC", vec!["Tank", "APC"], false),
        ("A&&B||C", vec!["C"], false),
        ("!(A&&B)", vec!["A", "B"], true),
    ] {
        let mut f = ObjectFilter::new();
        f.expr = expr.to_string();
        let got = f.matches(1, |l| labels.iter().any(|have| have.eq_ignore_ascii_case(l)));
        assert_eq!(got, want, "{expr} on {labels:?}");
    }
    assert_eq!(
        label_tokens("A && !B"),
        [LabelToken::And, LabelToken::Label("A".into()), LabelToken::Not, LabelToken::Label("B".into())]
    );
}

/// What a method call on a filter does today: the handle is a light userdata with no metatable, so Lua refuses to index
/// it. The exe's filter is a full userdata whose metatable is `_OFMETATABLE` (`__index = ObjectFilter`), which makes
/// `mrxplayer.lua:731-735` and `mrxharmstrike.lua:44` work there.
#[test]
fn a_method_call_on_a_filter_is_an_error() {
    let (sh, _) = host(Vec::new(), None);
    sh.exec("f = ObjectFilter.Create()", "t").unwrap();
    for call in ["f:SetFilter('Vehicle')", "f:Eval(A)"] {
        let error = sh.exec(call, "t").expect_err(call);
        assert!(error.to_string().contains("attempt to index"), "{call}: {error}");
    }
}
