//! The activation listeners' asset steps of `game_world.rs` (`ListenerAssets`) against the exe's own bytes. Each test reads
//! the vectors `mercs2_probe fn-vectors` wrote for the listener slot (`fn_vectors/<va>.yaml`, and `<va>_null.yaml` for the
//! run where the callees find nothing), gives the port's step the rows the case put in the exe's memory and the answers
//! the exe's stubs gave, and compares the calls in order with their arguments, and the latch word `0xED3B18`.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

use mercs2_engine::game_world::{self, begin_pool, HomingProjectileRow, ListenerAssets, ListenerPools};
use mercs2_formats::fn_vectors::{Case, End, Vectors};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
/// The ModelName container the lookups name.
const MODEL_NAME: u32 = 0x00DF_6C08;
/// What the `0x516390` stub answers.
const ROOT: u32 = 0x0000_1234;

type Begin = fn(&mut Host, u32, &mut Option<u32>) -> Result<(), String>;
type Deactivate = fn(&mut Host, u32) -> Result<(), String>;

/// One call a step made.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Lookup(u32),
    Parent(u32),
    Request { name: u32, ty: u32, priority: u32 },
    Root(u32),
    Has { name: u32, ty: u32 },
    Release { name: u32, ty: u32, priority: u32 },
    Set { key: u32, name: u32 },
    Remove { pool: u32, key: u32 },
}

/// A host holding what one case put in the exe's memory and what its stubs answered.
#[derive(Default)]
struct Host {
    fields: HashMap<(u32, u32, u32), u32>,
    spawn_rows: Vec<u32>,
    own_names: HashMap<u32, u32>,
    chain_name: Option<u32>,
    parent: u32,
    default_name: u32,
    record: Option<u16>,
    /// Where the request stub answered one value per call: whether call `n` found the record.
    found: Vec<bool>,
    requested: usize,
    /// Bit 3 of `[0xDF6C10]` set: ModelName's rows are not inherited.
    no_inherit: bool,
    has: Vec<bool>,
    asked: Cell<usize>,
    events: RefCell<Vec<Event>>,
}

impl ListenerPools for Host {
    fn has_row(&self, pool: u32, _key: u32) -> Result<bool, String> {
        Err(format!("0x{pool:08X}: no asset step asks has_row"))
    }
    fn row_word(&self, pool: u32, _key: u32) -> Result<Option<u32>, String> {
        Err(format!("0x{pool:08X}: no asset step asks row_word"))
    }
    fn remove_row(&mut self, pool: u32, key: u32) -> Result<(), String> {
        self.events.borrow_mut().push(Event::Remove { pool, key });
        Ok(())
    }
    fn homing_projectile_row(&self, _key: u32) -> Result<Option<HomingProjectileRow>, String> {
        Err("no asset step reads a projectile row".to_string())
    }
    fn homing_weapon_count_down(&mut self, _weapon: u32) -> Result<(), String> {
        Err("no asset step counts a weapon down".to_string())
    }
    fn call_unported(&mut self, callee: u32, _args: &[u32]) -> Result<(), String> {
        Err(format!("0x{callee:08X}: no asset step calls an unported function"))
    }
}

impl ListenerAssets for Host {
    fn row_field(&self, pool: u32, key: u32, at: u32) -> Result<Option<u32>, String> {
        Ok(self.fields.get(&(pool, key, at)).copied())
    }
    fn row_fields(&self, pool: u32, _key: u32, at: u32) -> Result<Vec<u32>, String> {
        assert!([(begin_pool::SPAWN_ON_DEATH, 4), (begin_pool::DEBRIS_EFFECT, 0xC)].contains(&(pool, at)), "a walk a spec built");
        Ok(self.spawn_rows.clone())
    }
    fn own_model_name(&self, key: u32) -> Result<Option<u32>, String> {
        Ok(self.own_names.get(&key).copied())
    }
    fn model_name(&self, key: u32) -> Result<Option<u32>, String> {
        self.events.borrow_mut().push(Event::Lookup(key));
        Ok(self.chain_name)
    }
    fn parent(&self, key: u32) -> Result<u32, String> {
        self.events.borrow_mut().push(Event::Parent(key));
        Ok(self.parent)
    }
    fn model_names_inherit(&self) -> Result<bool, String> {
        Ok(!self.no_inherit)
    }
    fn default_model_name(&self) -> Result<u32, String> {
        Ok(self.default_name)
    }
    fn request(&mut self, name: u32, ty: u32, priority: u32) -> Result<Option<u16>, String> {
        self.events.borrow_mut().push(Event::Request { name, ty, priority });
        if self.found.is_empty() {
            return Ok(self.record);
        }
        let n = self.requested;
        self.requested += 1;
        let found = *self.found.get(n).ok_or_else(|| format!("request {n}: the spec answers {} requests", self.found.len()))?;
        Ok(self.record.filter(|_| found))
    }
    fn has_record(&self, name: u32, ty: u32) -> Result<bool, String> {
        self.events.borrow_mut().push(Event::Has { name, ty });
        let n = self.asked.get();
        self.asked.set(n + 1);
        self.has.get(n).copied().ok_or_else(|| format!("lookup {n}: the spec answers {} lookups", self.has.len()))
    }
    fn release(&mut self, name: u32, ty: u32, priority: u32) -> Result<(), String> {
        self.events.borrow_mut().push(Event::Release { name, ty, priority });
        Ok(())
    }
    fn set_model_name(&mut self, key: u32, name: u32) -> Result<(), String> {
        self.events.borrow_mut().push(Event::Set { key, name });
        Ok(())
    }
    fn link_root(&self, key: u32) -> Result<u32, String> {
        self.events.borrow_mut().push(Event::Root(key));
        Ok(ROOT)
    }
}

fn load(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert!(!v.cases.is_empty() && v.cases.iter().all(|c| c.end == End::Returned), "every case returns");
    v
}

fn is_null(v: &Vectors) -> bool {
    v.header("name").expect("name").ends_with("_null")
}

/// The bytes the case gave the spec's argument `name`.
fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
    let args = v.header("args").expect("args header");
    let i = args.split(',').position(|a| a.split(':').next() == Some(name)).unwrap_or_else(|| panic!("no argument {name}"));
    &c.inputs[i]
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("a word"))
}

/// The exe's calls of case `n` in the port's terms. The latch path's unused lookup (`0x6496B0` on `0xDF6B88`) is left out:
/// the function drops its result. The walk specs set `0xDF6B90` bit 3, so every parent call recorded is the walk's.
fn exe_events(v: &Vectors, n: usize) -> Vec<Event> {
    let mut out = Vec::new();
    let mut looked = None;
    for call in v.calls(n, 0).expect("the calls decode") {
        let a = |name: &str| call.args.iter().find(|a| a.name == name).unwrap_or_else(|| panic!("{}: no arg {name}", call.stub));
        let asset = |name: &str| (word(&a(name).bytes, 0), word(&a(name).bytes, 4));
        match call.stub.as_str() {
            "req" => {
                let (name, ty) = asset("req");
                out.push(Event::Request { name, ty, priority: a("priority").word });
            }
            "root" => out.push(Event::Root(a("key").word)),
            "find" if a("cont").word == MODEL_NAME => out.push(Event::Lookup(a("key").word)),
            "parent" => out.push(Event::Parent(a("key").word)),
            "has" => {
                let (name, ty) = asset("req");
                looked = Some((name, ty));
                out.push(Event::Has { name, ty });
            }
            "release" => {
                let (name, ty) = looked.expect("a release follows its lookup");
                out.push(Event::Release { name, ty, priority: a("priority").word });
            }
            "remove" => out.push(Event::Remove { pool: a("pool").word, key: a("key").word }),
            "set" => {
                assert_eq!((a("cont").word, a("a").word, a("b").word), (MODEL_NAME, 0, 0), "case {n}: the ModelName write");
                out.push(Event::Set { key: a("key").word, name: word(&a("name").bytes, 0) });
            }
            "find" | "probe" => {}
            other => panic!("unknown stub {other}"),
        }
    }
    out
}

/// A begin step: every case's calls and latch word against the exe's. Some cases latch and, unless `all_may_latch`, some
/// do not.
fn begin(v: &Vectors, all_may_latch: bool, setup: impl Fn(&Vectors, &Case) -> Host, step: Begin) {
    let mut latched = 0;
    for (n, c) in v.cases.iter().enumerate() {
        let key = c.input_u32(0);
        let mut host = setup(v, c);
        let mut latch = None;
        step(&mut host, key, &mut latch).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
        assert_eq!(*host.events.borrow(), exe_events(v, n), "case {} key {key:#x}: calls", c.index);
        assert_eq!(latch.unwrap_or_else(|| word(input(v, c, "latch"), 0)), c.output_u32(1), "case {} key {key:#x}: latch 0xED3B18", c.index);
        latched += usize::from(latch.is_some());
    }
    assert!(latched > 0 && (all_may_latch || latched < v.cases.len()), "{latched} of {} latched", v.cases.len());
}

/// A deactivate step: every case's calls against the exe's.
fn deactivate(v: &Vectors, setup: impl Fn(&Vectors, &Case) -> Host, step: Deactivate) {
    for (n, c) in v.cases.iter().enumerate() {
        let key = c.input_u32(0);
        let mut host = setup(v, c);
        step(&mut host, key).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
        assert_eq!(*host.events.borrow(), exe_events(v, n), "case {} key {key:#x}: calls", c.index);
    }
}

/// The record the request stub answers in this file: the case's state word, or none in a `_null` file.
fn record(v: &Vectors, c: &Case) -> Option<u16> {
    let rec = input(v, c, "rec");
    (!is_null(v)).then(|| u16::from_le_bytes([rec[0x14], rec[0x15]]))
}

/// The rows of the spec-built container of `0x5857E0`: key slot `i` of `keys` owns the row at `0x20 i`; `offsets` are the
/// words the step may read.
fn pool_rows(v: &Vectors, c: &Case, pool: u32, offsets: &[u32]) -> Host {
    let (keys, rows) = (input(v, c, "keys"), input(v, c, "rows"));
    let mut host = Host::default();
    for i in 1..4 {
        for &at in offsets {
            host.fields.insert((pool, word(keys, 4 * i), at), word(rows, 0x20 * i + at as usize));
        }
    }
    host
}

/// One single-asset begin: the row word at `at` of `pool`.
fn single(text: &str, function: &str, pool: u32, at: u32, step: Begin) {
    let v = load(text, function);
    let setup = |v: &Vectors, c: &Case| {
        let mut h = pool_rows(v, c, pool, &[at]);
        h.record = record(v, c);
        h
    };
    begin(&v, false, setup, step);
}

#[test]
fn fn_0066c7f0_scrub_begin() {
    single(include_str!("fn_vectors/0066c7f0.vec"), "0x0066c7f0", begin_pool::SCRUB_OBJECT, 0, game_world::scrub_begin::<Host>);
}

#[test]
fn fn_0066c7f0_null_scrub_begin() {
    single(include_str!("fn_vectors/0066c7f0_null.vec"), "0x0066c7f0", begin_pool::SCRUB_OBJECT, 0, game_world::scrub_begin::<Host>);
}

#[test]
fn fn_0066d250_terrain_begin() {
    single(include_str!("fn_vectors/0066d250.vec"), "0x0066d250", begin_pool::TERRAIN_OBJECT, 0, game_world::terrain_begin::<Host>);
}

#[test]
fn fn_0066d250_null_terrain_begin() {
    single(include_str!("fn_vectors/0066d250_null.vec"), "0x0066d250", begin_pool::TERRAIN_OBJECT, 0, game_world::terrain_begin::<Host>);
}

#[test]
fn fn_0066d5b0_low_res_terrain_begin() {
    single(include_str!("fn_vectors/0066d5b0.vec"), "0x0066d5b0", begin_pool::LOW_RES_TERRAIN_OBJECT, 0, game_world::low_res_terrain_begin::<Host>);
}

#[test]
fn fn_0066d5b0_null_low_res_terrain_begin() {
    single(include_str!("fn_vectors/0066d5b0_null.vec"), "0x0066d5b0", begin_pool::LOW_RES_TERRAIN_OBJECT, 0, game_world::low_res_terrain_begin::<Host>);
}

#[test]
fn fn_0066c1f0_object_script_asset_begin() {
    single(include_str!("fn_vectors/0066c1f0.vec"), "0x0066c1f0", begin_pool::OBJECT_SCRIPT, 0, game_world::object_script_asset_begin::<Host>);
}

#[test]
fn fn_0066c1f0_null_object_script_asset_begin() {
    single(include_str!("fn_vectors/0066c1f0_null.vec"), "0x0066c1f0", begin_pool::OBJECT_SCRIPT, 0, game_world::object_script_asset_begin::<Host>);
}

#[test]
fn fn_0066a720_entrance_parameters_begin() {
    single(include_str!("fn_vectors/0066a720.vec"), "0x0066a720", begin_pool::ENTRANCE_PARAMETERS, 0x14, game_world::entrance_parameters_begin::<Host>);
}

#[test]
fn fn_0066a720_null_entrance_parameters_begin() {
    single(include_str!("fn_vectors/0066a720_null.vec"), "0x0066a720", begin_pool::ENTRANCE_PARAMETERS, 0x14, game_world::entrance_parameters_begin::<Host>);
}

#[test]
fn fn_0066f180_debris_begin() {
    single(include_str!("fn_vectors/0066f180.vec"), "0x0066f180", begin_pool::RT_DEBRIS, 0x10, game_world::debris_begin::<Host>);
}

#[test]
fn fn_0066f180_null_debris_begin() {
    single(include_str!("fn_vectors/0066f180_null.vec"), "0x0066f180", begin_pool::RT_DEBRIS, 0x10, game_world::debris_begin::<Host>);
}

/// A weapon listener's host: the rows, the ModelName answer (the name row of slot 3 where `0x6496B0` answers index 0, none
/// where it answers -1) and the default record's name.
fn weapon_host(v: &Vectors, c: &Case, pool: u32, offsets: &[u32]) -> Host {
    let mut h = pool_rows(v, c, pool, offsets);
    h.chain_name = (!is_null(v)).then(|| word(input(v, c, "nrows"), 0x0C));
    h.default_name = word(input(v, c, "names"), 0x7C);
    h
}

fn weapon_begin(text: &str, function: &str, pool: u32, offsets: &[u32], step: Begin) {
    let v = load(text, function);
    let setup = |v: &Vectors, c: &Case| {
        let mut h = weapon_host(v, c, pool, offsets);
        h.record = record(v, c);
        h
    };
    // every `_null` case with a name latches
    begin(&v, true, setup, step);
}

#[test]
fn fn_00666e30_weapon_thrown_begin() {
    weapon_begin(include_str!("fn_vectors/00666e30.vec"), "0x00666e30", begin_pool::WEAPON_THROWN, &[0], game_world::weapon_thrown_begin::<Host>);
}

#[test]
fn fn_00666e30_null_weapon_thrown_begin() {
    weapon_begin(include_str!("fn_vectors/00666e30_null.vec"), "0x00666e30", begin_pool::WEAPON_THROWN, &[0], game_world::weapon_thrown_begin::<Host>);
}

#[test]
fn fn_006660e0_weapon_projectile_base_begin() {
    weapon_begin(include_str!("fn_vectors/006660e0.vec"), "0x006660e0", begin_pool::WEAPON_PROJECTILE_BASE, &[4, 8], game_world::weapon_projectile_base_begin::<Host>);
}

#[test]
fn fn_006660e0_null_weapon_projectile_base_begin() {
    weapon_begin(include_str!("fn_vectors/006660e0_null.vec"), "0x006660e0", begin_pool::WEAPON_PROJECTILE_BASE, &[4, 8], game_world::weapon_projectile_base_begin::<Host>);
}

fn weapon_deactivate(text: &str, found: bool) {
    let v = load(text, "0x00667000");
    let setup = |v: &Vectors, c: &Case| {
        let mut h = weapon_host(v, c, begin_pool::WEAPON_THROWN, &[0]);
        h.has = vec![found];
        h
    };
    deactivate(&v, setup, game_world::weapon_thrown_deactivate::<Host>);
}

#[test]
fn fn_00667000_weapon_thrown_deactivate() {
    weapon_deactivate(include_str!("fn_vectors/00667000.vec"), true);
}

#[test]
fn fn_00667000_null_weapon_thrown_deactivate() {
    weapon_deactivate(include_str!("fn_vectors/00667000_null.vec"), false);
}

/// A walk's host: rows `N - 1` down to 0 (the order the spec's walk gives, each row's template at `at`), the ModelName
/// rows of keys 1 and 2 (none while the table's count `+0x34` is 0), the inherit bit, the parent and its name, and the
/// default.
fn spawn_host(v: &Vectors, c: &Case, at: usize) -> Host {
    let n = word(input(v, c, "count"), 0) as usize;
    assert!(n <= 4, "case {}: {n} rows, the spec holds 4", c.index);
    let (rows, keys, names, table) = (input(v, c, "srows"), input(v, c, "mkeys"), input(v, c, "nrows"), input(v, c, "names"));
    let null = is_null(v);
    let used = word(table, 0x34) != 0;
    Host {
        spawn_rows: (0..n).rev().map(|i| word(rows, 0x10 * i + at)).collect(),
        own_names: (1..3).filter(|_| used).map(|slot| (word(keys, 4 * slot), word(names, 4 * slot))).collect(),
        chain_name: (!null).then(|| word(names, 0x0C)),
        no_inherit: word(table, 0x08) & 8 != 0,
        // the `_null` specs' parent stub answers 0, the others 0x77
        parent: if null { 0 } else { 0x77 },
        default_name: word(table, 0x7C),
        ..Host::default()
    }
}

#[test]
fn fn_0066af60_spawn_on_death_begin() {
    let v = load(include_str!("fn_vectors/0066af60.vec"), "0x0066af60");
    let setup = |v: &Vectors, c: &Case| {
        let mut h = spawn_host(v, c, 4);
        h.record = record(v, c);
        h
    };
    begin(&v, false, setup, game_world::spawn_on_death_begin::<Host>);
}

#[test]
fn fn_0066af60_null_spawn_on_death_begin() {
    let v = load(include_str!("fn_vectors/0066af60_null.vec"), "0x0066af60");
    let setup = |v: &Vectors, c: &Case| {
        let mut h = spawn_host(v, c, 4);
        h.record = record(v, c);
        h
    };
    begin(&v, false, setup, game_world::spawn_on_death_begin::<Host>);
}

#[test]
fn fn_0066df00_debris_effect_begin() {
    let v = load(include_str!("fn_vectors/0066df00.vec"), "0x0066df00");
    let setup = |v: &Vectors, c: &Case| {
        let mut h = spawn_host(v, c, 0xC);
        h.record = record(v, c);
        h.found = vec![true, false, true, false];
        h
    };
    begin(&v, false, setup, game_world::debris_effect_begin::<Host>);
}

fn spawn_deactivate(text: &str, function: &str, at: usize, step: Deactivate) {
    let v = load(text, function);
    let setup = |v: &Vectors, c: &Case| {
        let mut h = spawn_host(v, c, at);
        h.has = vec![true, false, true, false];
        h
    };
    deactivate(&v, setup, step);
}

#[test]
fn fn_0066b1b0_spawn_on_death_deactivate() {
    spawn_deactivate(include_str!("fn_vectors/0066b1b0.vec"), "0x0066b1b0", 4, game_world::spawn_on_death_deactivate::<Host>);
}

#[test]
fn fn_0066e150_debris_effect_deactivate() {
    spawn_deactivate(include_str!("fn_vectors/0066e150.vec"), "0x0066e150", 0xC, game_world::debris_effect_deactivate::<Host>);
}
