//! The port's fixed bodies at a capture's viewer against the capture's Havok world.
//!
//! Each table in `gate_data/capture_bodies/` is one capture of the running retail game, written by
//! [`gate_table.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/c3_cell_collision/gates/gate_table.py)
//! from [`body_census.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/c3_cell_collision/gates/body_census.py):
//! the hibernation grid's viewer (`0x179C800`), every layer whose keys the capture holds, and every
//! broadphase node of the world (`[[0x117504C]+0x23C]+0x54`) with its owner game object (property
//! `0x2001` → link `+0x40`): the owner's vtable, the constant its vtable `+0xE0` returns (kind), its key
//! (`+0x10`), its merge flag (`+0x15`) and the body's translation (`+0x110`), as bits.
//!
//! The run loads the capture's layers into the streaming world, steps it headless at the viewer until it
//! settles and puts in the physics of what it shows ([`StreamingWorld::physics_headless`]). The fixed
//! bodies it makes — the static owner's (`0xBA9368`) and the terrain owner's (`0xBAA0A0`) — must be the
//! capture's: the same multiset of (owner guid, owner kind, owner merge flag, translation bits).
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml` alone (no overlay), and fails when it is absent.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use mercs2_engine::game_world::{HavokOp, StreamingWorld};
use mercs2_engine::havok::{STATIC_OWNER, TERRAIN_OWNER};

/// One broadphase node of a capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub node: u32,
    /// Handle `+4`: 1 an entity (rigid body), 2 a phantom.
    pub typ: u8,
    /// The owner game object's vtable; 0 for a node without a `0x2001` link.
    pub owner_vt: u32,
    /// The constant the owner vtable's `+0xE0` returns; -1 without an owner.
    pub kind: i32,
    /// Owner `+0x10`.
    pub key: u32,
    /// Owner `+0x15`.
    pub flag15: u8,
    /// Body `+0x110`, as bits.
    pub pos: [u32; 3],
}

/// One capture's table.
pub struct Table {
    pub viewer: [u32; 3],
    pub layers: Vec<u32>,
    pub rows: Vec<Row>,
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s}: {e}"))
}

/// The table `gate_data/capture_bodies/<name>.tsv`.
pub fn table(name: &str) -> Table {
    let path = format!("{}/gate_data/capture_bodies/{name}.tsv", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let (mut viewer, mut layers, mut rows) = (None, Vec::new(), Vec::new());
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "viewer" => viewer = Some([hex(f[1]), hex(f[2]), hex(f[3])]),
            "layer" => layers.push(hex(f[1])),
            "body" => rows.push(Row {
                node: f[1].parse().unwrap_or_else(|e| panic!("{line}: {e}")),
                typ: f[2].parse().unwrap_or_else(|e| panic!("{line}: {e}")),
                owner_vt: hex(f[3]),
                kind: f[4].parse().unwrap_or_else(|e| panic!("{line}: {e}")),
                key: hex(f[5]),
                flag15: f[6].parse().unwrap_or_else(|e| panic!("{line}: {e}")),
                pos: [hex(f[7]), hex(f[8]), hex(f[9])],
            }),
            other => panic!("{path}: unknown row {other:?}"),
        }
    }
    Table { viewer: viewer.unwrap_or_else(|| panic!("{path}: no viewer row")), layers, rows }
}

/// The port at one capture's viewer: the streaming world with the capture's layers, stepped headless
/// until settled, and the Havok deltas its activations made.
pub struct CaptureRun {
    pub table: Table,
    pub world: StreamingWorld,
    pub ops: Vec<HavokOp>,
    /// The run's entity-key registry: its rows' activation states.
    pub guids: Rc<RefCell<mercs2_core::GuidMap>>,
    /// The retail `vz.wad` the run read.
    pub wad_path: String,
}

/// The most headless steps a run takes to settle.
const MAX_STEPS: usize = 400;

/// Run the port at capture `name`'s viewer.
pub fn run(name: &str) -> CaptureRun {
    let table = table(name);
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    let path = path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string();
    let mut assets = mercs2_engine::asset::AssetSource::open(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(4))
        .unwrap_or_else(|e| panic!("{e}"));
    let statics = data.static_block_layers().to_vec();
    let guids = Rc::new(RefCell::new(mercs2_core::GuidMap::new()));
    for &l in &table.layers {
        guids.borrow_mut().request_layer(mercs2_core::LayerOp::Load, l, !statics.contains(&l));
    }
    // No Havok world: the system-group counter is the one the streamer's builds draw from.
    let (_, mut world) = data.into_streaming_world(guids.clone(), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new());
    let viewer = table.viewer.map(f32::from_bits);
    let mut settled = false;
    for _ in 0..MAX_STEPS {
        world.step_headless(viewer, &|_| false).unwrap_or_else(|e| panic!("{name}: {e}"));
        if world.settled() {
            settled = true;
            break;
        }
    }
    assert!(settled, "{name}: the streaming world did not settle in {MAX_STEPS} steps");
    world.physics_headless().unwrap_or_else(|e| panic!("{name}: {e}"));
    let ops = world.take_havok_ops();
    CaptureRun { table, world, ops, guids, wad_path: path }
}

/// A fixed body: its owner's guid (`+0x10`), kind (vtable `+0xE0`) and merge flag (`+0x15`), and the
/// body's translation bits.
type Fixed = (u32, i32, bool, [u32; 3]);

/// The capture's rigid bodies of the static and terrain owners.
pub fn capture_fixed(t: &Table) -> BTreeMap<Fixed, usize> {
    let mut m = BTreeMap::new();
    for r in t.rows.iter().filter(|r| r.typ == 1 && (r.owner_vt == STATIC_OWNER || r.owner_vt == TERRAIN_OWNER)) {
        *m.entry((r.key, r.kind, r.flag15 != 0, r.pos)).or_default() += 1;
    }
    m
}

/// The port's fixed bodies among `ops`. Every unit is a placed entity, keyed by its guid.
pub fn port_fixed(ops: &[HavokOp]) -> BTreeMap<Fixed, usize> {
    let mut m = BTreeMap::new();
    for op in ops {
        if let HavokOp::Insert(unit, owner, bodies, _) = op {
            let key = u32::try_from(*unit).unwrap_or_else(|_| panic!("unit 0x{unit:X} is not an entity key"));
            assert_eq!(owner.guid, key, "unit 0x{unit:X}: its owner's guid is another entity's");
            for b in bodies {
                let t = b.body.motion.translation;
                *m.entry((owner.guid, owner.type_id, owner.flag_15, [t[0].to_bits(), t[1].to_bits(), t[2].to_bits()])).or_default() += 1;
            }
        }
    }
    m
}

/// One fixed body as a line, with its counts on both sides.
fn line(k: &Fixed, capture: usize, port: usize) -> String {
    format!("key 0x{:08X} kind {} flag {} at {:?}: capture {capture}, port {port}", k.0, k.1, k.2, k.3.map(f32::from_bits))
}

/// The differences between two multisets, as lines.
fn differences(capture: &BTreeMap<Fixed, usize>, port: &BTreeMap<Fixed, usize>) -> Vec<String> {
    let mut out = Vec::new();
    for (k, &n) in capture {
        let p = port.get(k).copied().unwrap_or(0);
        if p != n {
            out.push(line(k, n, p));
        }
    }
    for (k, &p) in port {
        if !capture.contains_key(k) {
            out.push(line(k, 0, p));
        }
    }
    out
}

/// Every node of capture `name` is either a rigid body owned by a physics-component game object or a
/// phantom without a link; its static and terrain owners' bodies are the port's, one for one, at the
/// same translation bits. Returns the number of fixed bodies.
fn fixed_bodies_match(name: &str) -> usize {
    let r = run(name);
    let unowned: Vec<&Row> = r.table.rows.iter().filter(|x| x.owner_vt == 0).collect();
    assert!(unowned.iter().all(|x| x.typ == 2), "{name}: rigid bodies without an owner: {unowned:?}");
    let capture = capture_fixed(&r.table);
    let port = port_fixed(&r.ops);
    let diff = differences(&capture, &port);
    assert!(diff.is_empty(), "{name}: {} differences:\n{}", diff.len(), diff.join("\n"));
    capture.values().sum()
}

/// The new game, hero in the opening boat: 65 rocks' static bodies and 14 terrain cells.
#[test]
fn the_new_game_start_holds_the_ports_fixed_bodies() {
    assert_eq!(fixed_bodies_match("new_game"), 79);
}

/// The clean load at the PMC headquarters: every one of the capture's 7 static and 5 terrain bodies is
/// the port's, and every unit the port puts in is a placed entity. The port also holds PMC-interior
/// pieces (layer block 667, at the interior's origin) that the capture does not; which of them retail
/// holds is not determined here, so those are not compared.
#[test]
fn the_clean_load_holds_the_captures_fixed_bodies() {
    let r = run("clean_load");
    let capture = capture_fixed(&r.table);
    let port = port_fixed(&r.ops);
    let missing: Vec<String> = capture.iter().filter(|(k, &n)| port.get(k).copied().unwrap_or(0) != n).map(|(k, &n)| line(k, n, port.get(k).copied().unwrap_or(0))).collect();
    assert!(missing.is_empty(), "{} capture bodies the port does not hold:\n{}", missing.len(), missing.join("\n"));
    assert_eq!(capture.values().sum::<usize>(), 12);
}

/// The fixed bodies of the owners of `keys` (owner key, layer) at capture `name`'s viewer: the
/// capture's and the port's must be the same multiset (none missing), and every port body of a key
/// must be on the layer (`collisionFilterInfo & 31`) paired with it, the layer the capture's bodies of
/// that owner carry (`+0x2C`). Returns the number of bodies.
fn owners_match(name: &str, keys: &[(u32, u32)]) -> usize {
    let r = run(name);
    let want: BTreeMap<u32, u32> = keys.iter().copied().collect();
    let capture: BTreeMap<Fixed, usize> = capture_fixed(&r.table).into_iter().filter(|(k, _)| want.contains_key(&k.0)).collect();
    let port: BTreeMap<Fixed, usize> = port_fixed(&r.ops).into_iter().filter(|(k, _)| want.contains_key(&k.0)).collect();
    let diff = differences(&capture, &port);
    assert!(diff.is_empty(), "{name}: {} differences:\n{}", diff.len(), diff.join("\n"));
    let mut layers = Vec::new();
    for op in &r.ops {
        if let HavokOp::Insert(_, owner, bodies, _) = op {
            if let Some(&layer) = want.get(&owner.guid) {
                layers.extend(bodies.iter().filter(|b| b.collision_filter_info & 31 != layer).map(|b| format!("0x{:08X}: filter info 0x{:08X}, the capture's layer {layer}", owner.guid, b.collision_filter_info)));
            }
        }
    }
    assert!(layers.is_empty(), "{name}: bodies on another layer:\n{}", layers.join("\n"));
    assert_eq!(capture.keys().map(|k| k.0).collect::<std::collections::BTreeSet<u32>>().len(), keys.len(), "{name}: the capture holds bodies of every key");
    capture.values().sum()
}

/// The mid-mission capture's 13 fences (`_global_fencechainlong` 0xDF6ACBC3 and 0x2963C180), whose
/// shapes the layer selector puts on the static owner's layer record slot `+0x0C` (6, `0x417A9D`):
/// each body is the port's, on layer 6 as in the capture (filter infos `0xF9A10006` at `0x1EB5FA00`,
/// key `0x000FEDB5`, and the like for the other twelve).
#[test]
fn the_mid_mission_fences_are_on_the_static_records_slot_0x0c() {
    let keys = [0x000F_EDB5, 0x000F_EDB7, 0x000F_EDB8, 0x000F_EDB9, 0x000F_EDBA, 0x000F_EDBB, 0x000F_EDBC, 0x000F_EDBD, 0x000F_EDBF, 0x000F_EDC0, 0x000F_EDC1, 0x000F_EDC3, 0x000F_EDC4];
    let keys: Vec<(u32, u32)> = keys.into_iter().map(|k| (k, 6)).collect();
    assert_eq!(owners_match("mid_mission", &keys), 13);
}

/// The static owners whose `_BuildingPhysics` row has `UseTerrainLayer` = 1 (the freeway bridge
/// `_maracaibo_freewaytrenchbridge01_overpass_autobridge` and the ramp `_mar_global_freewayelevatedlongramp`
/// in mid-mission, the cratered road `_commercial_roadstraight10_crater02` and the bridge pole
/// `_pmcoutpost_bridgepole` in flying-winch): their build slot `0x435E30` sets the record's `+0x08`..
/// `+0x14` to 1, and each body is on layer 1, as in the captures (`0x1E56302C` = `0xE5BD0001`, ...).
/// Beside them, the billboard `_global_billboard_bridge01`, which has no such row, stays on layer 3.
#[test]
fn the_terrain_layer_buildings_are_on_layer_1() {
    let mid = [(0x0010_31FC, 1), (0x0010_31FE, 1), (0x0012_1DF6, 1), (0x0010_31FD, 1), (0x0012_1E96, 1), (0x0010_320B, 1), (0x0010_320D, 1), (0x0010_320C, 1), (0x0011_1233, 3), (0x0011_1236, 3)];
    assert_eq!(owners_match("mid_mission", &mid), 10);
    let winch = [(0x0013_1468, 1), (0x0013_1453, 1), (0x000A_73B2, 1)];
    assert_eq!(owners_match("flying_winch", &winch), 3);
}

/// The mid-mission capture's two gates `_ocoutpost_wallgate` (model 0x1F746ABF, keys 0x000F9A63 and
/// 0x000F9A64): each owner holds a fixed body (`0x1D2AEA00`, `0x1E427A00`) and a body that moves (motion
/// type 4, `+0x2A` quality 3: `0x1E344800`, `0x1E726600`), both on layer 3. The static build slot
/// `0x435E30` builds both through CreatePhysics at quality 3: each port owner has one fixed body at the
/// capture's translation bits and one moving body of quality 3, both on layer 3.
///
/// The capture's moving bodies are not at their build pose: the template carries a `PoweredGate`
/// (`10.0` travel), and each door stands 6.999996 m and 6.999992 m above its fixed body (no f32 sum of
/// the build's 7.0, whose bits would be `0xC1D5D70A` and `0xC1D7FFC6`) with its motion's rotation0 and
/// rotation1 apart in the last bits (`0x1E344940`, `0x1E344950`): it has been driven and integrated since
/// it was built. The port's door is compared by the construction instead: at its build pose, which
/// shares the capture door's x and z bits.
#[test]
fn the_mid_mission_gates_build_their_moving_bodies_under_the_static_owner() {
    let r = run("mid_mission");
    for key in [0x000F_9A63u32, 0x000F_9A64] {
        let rows: Vec<&Row> = r.table.rows.iter().filter(|x| x.typ == 1 && x.owner_vt == STATIC_OWNER && x.key == key).collect();
        let bodies: Vec<&mercs2_engine::physics::hkp::body::WorldBody> = r
            .ops
            .iter()
            .filter_map(|op| match op {
                HavokOp::Insert(_, owner, bodies, _) if owner.guid == key => Some(bodies.iter()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!((rows.len(), bodies.len()), (2, 2), "0x{key:08X}: two capture bodies and two port bodies");
        let bits = |b: &mercs2_engine::physics::hkp::body::WorldBody| b.body.motion.translation.map(f32::to_bits);
        let fixed: Vec<_> = bodies.iter().filter(|b| b.body.is_fixed()).collect();
        let moving: Vec<_> = bodies.iter().filter(|b| !b.body.is_fixed()).collect();
        assert_eq!((fixed.len(), moving.len()), (1, 1), "0x{key:08X}: one fixed body and one that moves");
        let at = bits(fixed[0]);
        let fixed_row = rows.iter().find(|x| x.pos == [at[0], at[1], at[2]]).unwrap_or_else(|| panic!("0x{key:08X}: the port's fixed body at {at:08X?} is no capture body"));
        let door = rows.iter().find(|x| x.node != fixed_row.node).expect("the capture's other body");
        let m = bits(moving[0]);
        assert_eq!((m[0], m[2]), (door.pos[0], door.pos[2]), "0x{key:08X}: the door's x and z bits");
        assert_eq!((moving[0].quality_type, moving[0].collision_filter_info & 31, fixed[0].collision_filter_info & 31), (3, 3, 3), "0x{key:08X}: the door's quality, its layer and the fixed body's");
    }
}

/// The first link's body places the entity (the owners' entity sync `0x42FE80` takes `links[0]`,
/// `FUN_0042C040`). The mid-mission capture's two `Emplaced Recoiless Rifle (OC)` props (model
/// 0xDF3B2FD1, keys 0x00122502 and 0x0013C2C4) each hold a fixed base and a gun that moves (motion type 7
/// at `0x1DB23200` / `0x1E237C00`, 4 at `0x1E183600` / `0x1E38F400`), and each owner's `links[0]` is the
/// base's link (owner `+0x4C` → `0x20019798` = [`0x1D22EC80`, `0x1D09E5F0`], `0x1E5FBBD0` =
/// [`0x1E5F4AD0`, `0x1D09EBA0`]): the gun never places the entity. The port's first body of each owner
/// is the fixed base, at the capture base's translation bits, and the gun is the second, at the capture
/// gun's x and z bits; no unit of the two follows a body once it is in the world.
#[test]
fn the_mid_mission_rifles_first_link_is_the_fixed_base() {
    let CaptureRun { table, ops, .. } = run("mid_mission");
    let mut rt = mercs2_engine::runtime::GameRuntime::new(
        Rc::new(RefCell::new(mercs2_engine::audio::AudioEngine::default())),
        Rc::new(RefCell::new(mercs2_engine::ai::AiWorld::new())),
        Rc::new(RefCell::new(mercs2_engine::population::PopulationWorld::new())),
    );
    let mut units = Vec::new();
    for key in [0x0012_2502u32, 0x0013_C2C4] {
        let (unit, build) = ops
            .iter()
            .find_map(|op| match op {
                HavokOp::InsertOwner(unit, build, _) if build.owner.guid == key => Some((*unit, build)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("0x{key:08X}: the port builds no dynamic prop owner"));
        let rows: Vec<&Row> = table.rows.iter().filter(|x| x.typ == 1 && x.key == key).collect();
        assert_eq!((rows.len(), build.bodies.len()), (2, 2), "0x{key:08X}: two bodies on each side");
        let bits = |i: usize| build.bodies[i].body.motion.translation.map(f32::to_bits);
        let (base, gun) = (bits(0), bits(1));
        assert!(build.bodies[0].body.is_fixed() && !build.bodies[1].body.is_fixed(), "0x{key:08X}: the first body is the fixed base, the second the gun");
        let base_row = rows.iter().find(|x| x.pos == [base[0], base[1], base[2]]).unwrap_or_else(|| panic!("0x{key:08X}: the port's base at {base:08X?} is no capture body"));
        let gun_row = rows.iter().find(|x| x.node != base_row.node).expect("the capture's other body");
        assert_eq!((gun[0], gun[2]), (gun_row.pos[0], gun_row.pos[2]), "0x{key:08X}: the gun's x and z bits");
        units.push(unit);
    }
    rt.apply_havok_ops(ops).unwrap_or_else(|e| panic!("{e}"));
    rt.havok_game.flush(&mut rt.havok);
    let following: Vec<u64> = rt.havok_game.unit_transforms(&rt.havok).into_iter().map(|t| t.0).filter(|u| units.contains(u)).collect();
    assert!(following.is_empty(), "the rifles' units follow a body: {following:X?}");
}

// ---- the mid-mission and flying-winch captures, by cause ----
//
// At these two viewers the port does not hold every capture body. The gate: every fixed body the port
// holds is a capture body, bit for bit, unless its key is dead in the capture; every capture body the
// port lacks falls into a named cause, read from the capture's own rows (`<name>_rows.tsv`,
// [`gate_capture_rows.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/character_proxy/gates/gate_capture_rows.py):
// the hibernation-grid row of each body key, `mercs2_probe dump-hibernation --rows`, and each RuntimeHealth
// record's cur, `mercs2_probe dump-pool RuntimeHealth`) or from the port's own build of the key's model. An
// unclassified difference fails.

/// One capture's per-key rows: grid entries by key, RuntimeHealth cur by key.
struct KeyRows {
    grid: BTreeMap<u32, mercs2_core::hibernation::GridEntry>,
    health: BTreeMap<u32, f32>,
}

/// The table `gate_data/capture_bodies/<name>_rows.tsv`.
fn key_rows(name: &str) -> KeyRows {
    use mercs2_core::hibernation::{GridEntry, Quantized};
    let path = format!("{}/gate_data/capture_bodies/{name}_rows.tsv", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let (mut grid, mut health) = (BTreeMap::new(), BTreeMap::new());
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        let n = |i: usize| -> i64 { f[i].parse().unwrap_or_else(|e| panic!("{path}: {line}: {e}")) };
        match f[0] {
            "grid" => {
                let key = hex(f[1]);
                let e = GridEntry {
                    key,
                    q: Quantized { cell: n(9) as i32, bx: n(10) as u8, bz: n(11) as u8, ylo: n(12) as u8, yhi: n(13) as u8 },
                    r14: n(3) as u16,
                    rings: [n(4) as u8, n(5) as u8, n(6) as u8],
                    base: n(7) as u16,
                    is_static: n(8) != 0,
                    state: hex(f[2]) as u8,
                };
                assert!(grid.insert(key, e).is_none(), "{path}: two grid rows of 0x{key:08X}");
            }
            "health" => assert!(health.insert(hex(f[1]), f32::from_bits(hex(f[2]))).is_none(), "{path}: two health rows of {}", f[1]),
            other => panic!("{path}: unknown row {other:?}"),
        }
    }
    KeyRows { grid, health }
}

/// Why the port does not hold a capture body, or holds one the capture does not.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Cause {
    /// A runtime key (`0x4xxxxxxx`) the port's catalog does not hold: a script or population spawn, and
    /// the harness runs no Lua.
    RuntimeSpawn,
    /// RuntimeHealth cur 0 in the capture.
    Dead,
    /// Awake in the port, whose build of the key's model refuses it: the reason.
    Refused(String),
    /// Awake in the capture, asleep in the port: the capture's grid state keeps the row awake
    /// ([`mercs2_core::hibernation::evaluate`] of the captured row) where a cold start (the same row
    /// from state 0) leaves it asleep.
    Hysteresis,
    /// One of [`MOVED`]'s keys: awake in the port and built, every port body of the key that is not a
    /// capture body moves (not fixed), as many as the capture's unmatched bodies. The capture's moving
    /// bodies have been driven and integrated since they were built, the port's are at their build pose.
    Moved,
}

/// The keys whose moving bodies are compared by their construction instead of the capture's pose, each
/// with the test that compares them: (capture, key, test).
const MOVED: [(&str, u32, &str); 2] = [
    // `_ocoutpost_wallgate`, its door driven by the template's `PoweredGate`.
    ("mid_mission", 0x000F_9A63, "the_mid_mission_gates_build_their_moving_bodies_under_the_static_owner"),
    ("mid_mission", 0x000F_9A64, "the_mid_mission_gates_build_their_moving_bodies_under_the_static_owner"),
];

/// The cause of key `key`'s difference at run `r`, or `None` when no cause applies. A dead key is dead
/// whatever the port did; a key asleep in the port can only be hysteresis, and one awake in it only a
/// refusal.
fn cause(r: &CaptureRun, rows: &KeyRows, wad: &mut mercs2_engine::wad::Wad, key: u32) -> Option<Cause> {
    use mercs2_core::hibernation::{evaluate, HibernationScale, Viewer, MAX_VIEWERS};
    use mercs2_engine::havok::{self, FixedUnit, PlacedOwner, PropUnit};
    if rows.health.get(&key) == Some(&0.0) {
        return Some(Cause::Dead);
    }
    let Some(o) = r.world.placed(key) else {
        return (key & 0xF000_0000 == mercs2_core::RUNTIME_KEY_BASE).then_some(Cause::RuntimeSpawn);
    };
    match r.guids.borrow().state(key) {
        Some(0) => {
            let row = rows.grid.get(&key)?;
            let mut viewers = [None; MAX_VIEWERS];
            viewers[0] = Some(Viewer { position: r.table.viewer.map(f32::from_bits), local: true });
            let scale = HibernationScale::single_player();
            let cold = evaluate(&mercs2_core::hibernation::GridEntry { state: 0, ..*row }, &viewers, &scale);
            let held = evaluate(row, &viewers, &scale);
            return (row.state & 0x0F != 0 && held & 0x0F != 0 && cold & 0x0F == 0).then_some(Cause::Hysteresis);
        }
        Some(2) => {}
        _ => return None,
    }
    let container = match o.terrain_mesh {
        Some(tm) => mercs2_engine::wad::extract_container_typed(wad, tm, mercs2_engine::worldutil::TERRAINMESH_TYPE_HASH),
        None => mercs2_engine::wad::extract_container(wad, o.model?),
    };
    let model = havok::UnitModel::from_container(&container.unwrap_or_else(|e| panic!("0x{key:08X}: {e}"))).unwrap_or_else(|e| panic!("0x{key:08X}: {e}"))?;
    let (matrix, enable, mut counter) = (havok::entity_matrix(o.pos, o.quat), model.enable_bits(&model.intact), 0u16);
    let groups = havok::groups(None, &mut counter);
    let refusal = match (o.terrain_mesh, havok::placed_owner(&o.physics)) {
        (Some(_), _) => match havok::fixed_unit(&model, havok::class_record(havok::TERRAIN_OWNER).unwrap_or_else(|e| panic!("{e}")), matrix, enable, groups) {
            Ok(FixedUnit::Interim(why)) => Some(why),
            _ => None,
        },
        (None, PlacedOwner::Static) => match havok::fixed_unit(&model, &havok::static_record(o.physics.building.as_ref()).unwrap_or_else(|e| panic!("0x{key:08X}: {e}")), matrix, enable, groups) {
            Ok(FixedUnit::Interim(why)) => Some(why),
            _ => None,
        },
        (None, PlacedOwner::Out(why)) => Some(why),
        (None, PlacedOwner::Prop) => match havok::prop_unit(&model, key, &o.physics, matrix, enable, groups) {
            Ok(PropUnit::Interim(why)) => Some(why),
            _ => None,
        },
    };
    refusal.map(Cause::Refused)
}

/// Capture `name`'s differences by cause: (keys, capture bodies, port bodies) per cause. Panics on a port
/// body that is not a capture body unless its key is dead or its bodies moved ([`Cause::Moved`]), and on
/// a difference no cause explains.
fn differences_by_cause(name: &str) -> BTreeMap<Cause, (usize, usize, usize)> {
    let r = run(name);
    let rows = key_rows(name);
    let mut wad = mercs2_engine::wad::open(&r.wad_path).unwrap_or_else(|e| panic!("{e}"));
    let capture = capture_fixed(&r.table);
    let port = port_fixed(&r.ops);
    // Per key: its capture bodies and port bodies that are not matched one for one.
    let mut by_key: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
    for (k, &n) in &capture {
        let p = port.get(k).copied().unwrap_or(0);
        if p < n {
            by_key.entry(k.0).or_default().0 += n - p;
        }
    }
    let mut unmatched_port: BTreeMap<u32, Vec<Fixed>> = BTreeMap::new();
    for (k, &p) in &port {
        let n = capture.get(k).copied().unwrap_or(0);
        if p > n {
            by_key.entry(k.0).or_default().1 += p - n;
            unmatched_port.entry(k.0).or_default().push(*k);
        }
    }
    // The port's bodies that move (not fixed), as their (owner, translation) keys.
    let moving: std::collections::BTreeSet<Fixed> = r
        .ops
        .iter()
        .filter_map(|op| match op {
            HavokOp::Insert(_, owner, bodies, _) => Some(bodies.iter().filter(|b| !b.body.is_fixed()).map(move |b| {
                let t = b.body.motion.translation;
                (owner.guid, owner.type_id, owner.flag_15, [t[0].to_bits(), t[1].to_bits(), t[2].to_bits()])
            })),
            _ => None,
        })
        .flatten()
        .collect();
    let mut out: BTreeMap<Cause, (usize, usize, usize)> = BTreeMap::new();
    let mut unexplained = Vec::new();
    for (&key, &(c, p)) in &by_key {
        let listed = MOVED.iter().any(|&(n, k, _)| n == name && k == key);
        let moved = || (listed && c == p && unmatched_port.get(&key).is_some_and(|b| b.iter().all(|k| moving.contains(k)))).then_some(Cause::Moved);
        match cause(&r, &rows, &mut wad, key).or_else(moved) {
            Some(cause) if p == 0 || cause == Cause::Dead || cause == Cause::Moved => {
                let e = out.entry(cause).or_default();
                (e.0, e.1, e.2) = (e.0 + 1, e.1 + c, e.2 + p);
            }
            other => unexplained.push(format!("0x{key:08X}: capture {c}, port {p}, cause {other:?}")),
        }
    }
    for (cause, (k, c, p)) in &out {
        println!("{name}: {cause:?}: {k} keys, capture {c} bodies, port {p}");
    }
    assert!(unexplained.is_empty(), "{name}: {} differences without a cause:\n{}", unexplained.len(), unexplained.join("\n"));
    out
}

/// The mid-mission capture: 38 runtime spawns (152 bodies), 7 dead keys (2 capture bodies, 14 port
/// bodies; among them the fences 0x000FEDBE and 0x000FEDC2, built on the static record's slot `+0x0C`
/// like the 13 live ones), the two gates 0x000F9A63 and 0x000F9A64 whose doors the capture has driven
/// (one body each) and 13 rows the capture's history keeps awake.
#[test]
fn the_mid_mission_differences_have_named_causes() {
    let want: BTreeMap<Cause, (usize, usize, usize)> = [
        (Cause::RuntimeSpawn, (38, 152, 0)),
        (Cause::Dead, (7, 2, 14)),
        (Cause::Moved, (2, 2, 2)),
        (Cause::Hysteresis, (13, 13, 0)),
    ]
    .into_iter()
    .collect();
    assert_eq!(differences_by_cause("mid_mission"), want);
}

/// The flying-winch capture: 74 runtime spawns (295 bodies), layer 19's attachment `0x41B670` (38 keys,
/// 152 bodies, its nodes 5 and 6), one owner whose first link's body has no shape (1 key, 2 bodies) and
/// 21 rows the capture's history keeps awake (46 bodies).
#[test]
fn the_flying_winch_differences_have_named_causes() {
    let attachment = |node: &str| Cause::Refused(format!("{node}: layer 19 takes the attachment 0x41B670 (SecuROM-moved), which is not ported"));
    let want: BTreeMap<Cause, (usize, usize, usize)> = [
        (Cause::RuntimeSpawn, (74, 295, 0)),
        (Cause::Refused("node 0: the first link's body has no shape and another body moves; the port keeps no body without a collidable, and the first link's body places the entity (0x42FE80)".into()), (1, 2, 0)),
        (attachment("node 5"), (20, 80, 0)),
        (attachment("node 6"), (18, 72, 0)),
        (Cause::Hysteresis, (21, 46, 0)),
    ]
    .into_iter()
    .collect();
    assert_eq!(differences_by_cause("flying_winch"), want);
}

/// The fixed bodies of the owners of `keys` (owner key, layer) at capture `name`'s viewer: the
/// capture's and the port's must be the same multiset (none missing), and every port body of a key
/// must be on the layer (`collisionFilterInfo & 31`) paired with it, the layer the capture's bodies of
/// that owner carry (`+0x2C`). Returns the number of bodies.
fn owners_match(name: &str, keys: &[(u32, u32)]) -> usize {
    let r = run(name);
    let want: BTreeMap<u32, u32> = keys.iter().copied().collect();
    let capture: BTreeMap<Fixed, usize> = capture_fixed(&r.table).into_iter().filter(|(k, _)| want.contains_key(&k.0)).collect();
    let port: BTreeMap<Fixed, usize> = port_fixed(&r.ops).into_iter().filter(|(k, _)| want.contains_key(&k.0)).collect();
    let diff = differences(&capture, &port);
    assert!(diff.is_empty(), "{name}: {} differences:\n{}", diff.len(), diff.join("\n"));
    let mut layers = Vec::new();
    for op in &r.ops {
        if let HavokOp::Insert(_, owner, bodies, _) = op {
            if let Some(&layer) = want.get(&owner.guid) {
                layers.extend(bodies.iter().filter(|b| b.collision_filter_info & 31 != layer).map(|b| format!("0x{:08X}: filter info 0x{:08X}, the capture's layer {layer}", owner.guid, b.collision_filter_info)));
            }
        }
    }
    assert!(layers.is_empty(), "{name}: bodies on another layer:\n{}", layers.join("\n"));
    assert_eq!(capture.keys().map(|k| k.0).collect::<std::collections::BTreeSet<u32>>().len(), keys.len(), "{name}: the capture holds bodies of every key");
    capture.values().sum()
}

/// The mid-mission capture's 13 fences (`_global_fencechainlong` 0xDF6ACBC3 and 0x2963C180), whose
/// shapes the layer selector puts on the static owner's layer record slot `+0x0C` (6, `0x417A9D`):
/// each body is the port's, on layer 6 as in the capture (filter infos `0xF9A10006` at `0x1EB5FA00`,
/// key `0x000FEDB5`, and the like for the other twelve).
#[test]
fn the_mid_mission_fences_are_on_the_static_records_slot_0x0c() {
    let keys = [0x000F_EDB5, 0x000F_EDB7, 0x000F_EDB8, 0x000F_EDB9, 0x000F_EDBA, 0x000F_EDBB, 0x000F_EDBC, 0x000F_EDBD, 0x000F_EDBF, 0x000F_EDC0, 0x000F_EDC1, 0x000F_EDC3, 0x000F_EDC4];
    let keys: Vec<(u32, u32)> = keys.into_iter().map(|k| (k, 6)).collect();
    assert_eq!(owners_match("mid_mission", &keys), 13);
}

/// The static owners whose `_BuildingPhysics` row has `UseTerrainLayer` = 1 (the freeway bridge
/// `_maracaibo_freewaytrenchbridge01_overpass_autobridge` and the ramp `_mar_global_freewayelevatedlongramp`
/// in mid-mission, the cratered road `_commercial_roadstraight10_crater02` and the bridge pole
/// `_pmcoutpost_bridgepole` in flying-winch): their build slot `0x435E30` sets the record's `+0x08`..
/// `+0x14` to 1, and each body is on layer 1, as in the captures (`0x1E56302C` = `0xE5BD0001`, ...).
/// Beside them, the billboard `_global_billboard_bridge01`, which has no such row, stays on layer 3.
#[test]
fn the_terrain_layer_buildings_are_on_layer_1() {
    let mid = [(0x0010_31FC, 1), (0x0010_31FE, 1), (0x0012_1DF6, 1), (0x0010_31FD, 1), (0x0012_1E96, 1), (0x0010_320B, 1), (0x0010_320D, 1), (0x0010_320C, 1), (0x0011_1233, 3), (0x0011_1236, 3)];
    assert_eq!(owners_match("mid_mission", &mid), 10);
    let winch = [(0x0013_1468, 1), (0x0013_1453, 1), (0x000A_73B2, 1)];
    assert_eq!(owners_match("flying_winch", &winch), 3);
}

/// The mid-mission capture's two gates `_ocoutpost_wallgate` (model 0x1F746ABF, keys 0x000F9A63 and
/// 0x000F9A64): each owner holds a fixed body (`0x1D2AEA00`, `0x1E427A00`) and a body that moves (motion
/// type 4, `+0x2A` quality 3: `0x1E344800`, `0x1E726600`), both on layer 3. The static build slot
/// `0x435E30` builds both through CreatePhysics at quality 3: each port owner has one fixed body at the
/// capture's translation bits and one moving body of quality 3, both on layer 3.
///
/// The capture's moving bodies are not at their build pose: the template carries a `PoweredGate`
/// (`10.0` travel), and each door stands 6.999996 m and 6.999992 m above its fixed body (no f32 sum of
/// the build's 7.0, whose bits would be `0xC1D5D70A` and `0xC1D7FFC6`) with its motion's rotation0 and
/// rotation1 apart in the last bits (`0x1E344940`, `0x1E344950`): it has been driven and integrated since
/// it was built. The port's door is compared by the construction instead: at its build pose, which
/// shares the capture door's x and z bits.
#[test]
fn the_mid_mission_gates_build_their_moving_bodies_under_the_static_owner() {
    let r = run("mid_mission");
    for key in [0x000F_9A63u32, 0x000F_9A64] {
        let rows: Vec<&Row> = r.table.rows.iter().filter(|x| x.typ == 1 && x.owner_vt == STATIC_OWNER && x.key == key).collect();
        let bodies: Vec<&mercs2_engine::physics::hkp::body::WorldBody> = r
            .ops
            .iter()
            .filter_map(|op| match op {
                HavokOp::Insert(_, owner, bodies, _) if owner.guid == key => Some(bodies.iter()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!((rows.len(), bodies.len()), (2, 2), "0x{key:08X}: two capture bodies and two port bodies");
        let bits = |b: &mercs2_engine::physics::hkp::body::WorldBody| b.body.motion.translation.map(f32::to_bits);
        let fixed: Vec<_> = bodies.iter().filter(|b| b.body.is_fixed()).collect();
        let moving: Vec<_> = bodies.iter().filter(|b| !b.body.is_fixed()).collect();
        assert_eq!((fixed.len(), moving.len()), (1, 1), "0x{key:08X}: one fixed body and one that moves");
        let at = bits(fixed[0]);
        let fixed_row = rows.iter().find(|x| x.pos == [at[0], at[1], at[2]]).unwrap_or_else(|| panic!("0x{key:08X}: the port's fixed body at {at:08X?} is no capture body"));
        let door = rows.iter().find(|x| x.node != fixed_row.node).expect("the capture's other body");
        let m = bits(moving[0]);
        assert_eq!((m[0], m[2]), (door.pos[0], door.pos[2]), "0x{key:08X}: the door's x and z bits");
        assert_eq!((moving[0].quality_type, moving[0].collision_filter_info & 31, fixed[0].collision_filter_info & 31), (3, 3, 3), "0x{key:08X}: the door's quality, its layer and the fixed body's");
    }
}

/// The first link's body places the entity (the owners' entity sync `0x42FE80` takes `links[0]`,
/// `FUN_0042C040`). The mid-mission capture's two `Emplaced Recoiless Rifle (OC)` props (model
/// 0xDF3B2FD1, keys 0x00122502 and 0x0013C2C4) each hold a fixed base and a gun that moves (motion type 7
/// at `0x1DB23200` / `0x1E237C00`, 4 at `0x1E183600` / `0x1E38F400`), and each owner's `links[0]` is the
/// base's link (owner `+0x4C` → `0x20019798` = [`0x1D22EC80`, `0x1D09E5F0`], `0x1E5FBBD0` =
/// [`0x1E5F4AD0`, `0x1D09EBA0`]): the gun never places the entity. The port's first body of each owner
/// is the fixed base, at the capture base's translation bits, and the gun is the second, at the capture
/// gun's x and z bits; no unit of the two follows a body once it is in the world.
#[test]
fn the_mid_mission_rifles_first_link_is_the_fixed_base() {
    let CaptureRun { table, ops, .. } = run("mid_mission");
    let mut rt = mercs2_engine::runtime::GameRuntime::new(
        Rc::new(RefCell::new(mercs2_engine::audio::AudioEngine::default())),
        Rc::new(RefCell::new(mercs2_engine::ai::AiWorld::new())),
        Rc::new(RefCell::new(mercs2_engine::population::PopulationWorld::new())),
    );
    let mut units = Vec::new();
    for key in [0x0012_2502u32, 0x0013_C2C4] {
        let (unit, build) = ops
            .iter()
            .find_map(|op| match op {
                HavokOp::InsertOwner(unit, build, _) if build.owner.guid == key => Some((*unit, build)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("0x{key:08X}: the port builds no dynamic prop owner"));
        let rows: Vec<&Row> = table.rows.iter().filter(|x| x.typ == 1 && x.key == key).collect();
        assert_eq!((rows.len(), build.bodies.len()), (2, 2), "0x{key:08X}: two bodies on each side");
        let bits = |i: usize| build.bodies[i].body.motion.translation.map(f32::to_bits);
        let (base, gun) = (bits(0), bits(1));
        assert!(build.bodies[0].body.is_fixed() && !build.bodies[1].body.is_fixed(), "0x{key:08X}: the first body is the fixed base, the second the gun");
        let base_row = rows.iter().find(|x| x.pos == [base[0], base[1], base[2]]).unwrap_or_else(|| panic!("0x{key:08X}: the port's base at {base:08X?} is no capture body"));
        let gun_row = rows.iter().find(|x| x.node != base_row.node).expect("the capture's other body");
        assert_eq!((gun[0], gun[2]), (gun_row.pos[0], gun_row.pos[2]), "0x{key:08X}: the gun's x and z bits");
        units.push(unit);
    }
    rt.apply_havok_ops(ops).unwrap_or_else(|e| panic!("{e}"));
    rt.havok_game.flush(&mut rt.havok);
    let following: Vec<u64> = rt.havok_game.unit_transforms(&rt.havok).into_iter().map(|t| t.0).filter(|u| units.contains(u)).collect();
    assert!(following.is_empty(), "the rifles' units follow a body: {following:X?}");
}

// ---- the two collision worlds of the running port, side by side ----
//
// The running game keeps two: the Havok world (`GameRuntime::havok`, which the streamer's `HavokOp`s fill
// and the world ray cast `0x4157C0` walks) and the triangle soup (`GameRuntime::gameplay.physics()`, a
// `StaticCollision` the streamer's `CollisionOp`s fill and today's `PhysicsQuery::raycast` reads). A
// consumer moved from the soup to the world ray cast gains what only the Havok world holds and loses what
// only the soup holds. The census below is that difference at a capture's viewer, by placed entity.
//
// The headless run makes no character and seats no rider: no phantom is in the Havok world, and no boat
// (a placed boat stands dormant, its body out of the world until a rider wakes it, `HavokGame::sync_boats`).

/// What one placed entity gives the two worlds.
#[derive(Default)]
struct Held {
    /// The owner kind of its links and the layer (`collisionFilterInfo & 31`) of each of its bodies in
    /// the Havok world's broadphase.
    havok: Option<(i32, Vec<u32>)>,
    /// The triangles of its soup unit.
    soup: Option<usize>,
}

/// The census at capture `name`'s viewer: each placed entity's category, and the Havok bodies' layers.
fn census(name: &str) -> (BTreeMap<&'static str, usize>, BTreeMap<u32, usize>) {
    use mercs2_engine::game_world::CollisionOp;
    use mercs2_engine::spawn::Archetype;
    use mercs2_engine::physics::hkp::broadphase::BroadphaseHandle;
    let CaptureRun { mut world, ops, .. } = run(name);
    let audio = Rc::new(RefCell::new(mercs2_engine::audio::AudioEngine::default()));
    let mut rt = mercs2_engine::runtime::GameRuntime::new(audio, Rc::new(RefCell::new(mercs2_engine::ai::AiWorld::new())), Rc::new(RefCell::new(mercs2_engine::population::PopulationWorld::new())));
    rt.apply_havok_ops(ops).unwrap_or_else(|e| panic!("{name}: {e}"));
    rt.havok_game.flush(&mut rt.havok);
    assert!(rt.havok_game.queued().is_empty(), "{name}: bodies left in the add queue after the flush");
    world.collision_headless().unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut held: BTreeMap<u32, Held> = BTreeMap::new();
    for op in world.take_collision_ops() {
        match op {
            CollisionOp::Insert(unit, tris) => {
                let key = u32::try_from(unit).unwrap_or_else(|_| panic!("{name}: soup unit 0x{unit:X} is not an entity key"));
                rt.gameplay.physics_mut().insert_unit(unit, &tris);
                let h = held.entry(key).or_default();
                assert!(h.soup.is_none(), "{name}: 0x{key:08X} inserted into the soup twice");
                h.soup = Some(tris.len());
            }
            CollisionOp::Remove(unit) => panic!("{name}: the headless census removed soup unit 0x{unit:X}"),
        }
    }
    let mut layers: BTreeMap<u32, usize> = BTreeMap::new();
    for node in rt.havok.broadphase().nodes().iter().skip(1) {
        let Some(h) = node.handle else { continue };
        assert!(matches!(h, BroadphaseHandle::Entity(_)), "{name}: {h:?} is in the Havok world of a run without characters");
        let link = rt.havok_game.links.get_handle(h).unwrap_or_else(|| panic!("{name}: {h:?} has no game link"));
        let layer = rt.havok.collidable(h).filter_info & 31;
        *layers.entry(layer).or_default() += 1;
        let entry = held.entry(link.owner.guid).or_default().havok.get_or_insert((link.owner.type_id, Vec::new()));
        assert_eq!(entry.0, link.owner.type_id, "{name}: 0x{:08X}'s bodies have two owner kinds", link.owner.guid);
        entry.1.push(layer);
    }
    let mut categories: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (&key, h) in &held {
        let o = world.placed(key).unwrap_or_else(|| panic!("{name}: 0x{key:08X} is held but not a placed entity"));
        let terrain = h.havok.as_ref().is_some_and(|(kind, _)| *kind == mercs2_engine::havok::TERRAIN_TYPE);
        let category = match (&h.havok, h.soup, o.archetype) {
            (Some(_), None, _) if terrain => "terrain cells: Havok only (the soup's ground is the heightfield)",
            (Some(_), Some(n), _) if !terrain && n > 0 => "Havok bodies and soup triangles",
            (Some(_), Some(0), _) if !terrain => "Havok bodies and a soup unit without triangles",
            (Some(_), None, _) if !terrain => "Havok bodies only (no complete authored collider for the soup)",
            (None, Some(n), Archetype::Vehicle(_)) if n > 0 => "soup only: a dormant placed vehicle",
            (None, Some(n), Archetype::Character) if n > 0 => "soup only: a placed character",
            (None, Some(n), Archetype::Prop) if n > 0 => "soup only: a prop (refused by the interim check or no Havok owner)",
            (None, Some(0), _) => "a soup unit without triangles only",
            (havok, soup, archetype) => panic!("{name}: 0x{key:08X} ({archetype:?}) holds Havok {havok:?} and soup {soup:?}"),
        };
        *categories.entry(category).or_default() += 1;
    }
    for (c, n) in &categories {
        println!("{name}: {n} {c}");
    }
    println!("{name}: Havok bodies by layer {layers:?}; interim refusals {}", world.stats().havok_interim);
    (categories, layers)
}

/// The new game's opening area: 69 entities in both worlds, the 14 terrain owners' cells only in the
/// Havok world, and the opening boat (dormant, no rider in a headless run) only in the soup. The Havok
/// world's 83 bodies by layer are the capture's broadphase census (layers 0: 35, 1: 14, 3: 31, 13: 4; the
/// notes page `n12_world_raycast/README.md` §8) less the boat owner's (vtable `0xBA9200`) one body, on
/// layer 0 in the capture (broadphase node 86).
#[test]
fn the_new_game_census_of_the_havok_world_and_the_soup() {
    let (categories, layers) = census("new_game");
    let want: BTreeMap<&str, usize> = [
        ("Havok bodies and soup triangles", 69),
        ("soup only: a dormant placed vehicle", 1),
        ("terrain cells: Havok only (the soup's ground is the heightfield)", 14),
    ]
    .into_iter()
    .collect();
    assert_eq!(categories, want);
    assert_eq!(layers, [(0, 34), (1, 14), (3, 31), (13, 4)].into_iter().collect());
}

// ---- the camera's rays through the port's world at a capture's viewer ----

#[path = "n12_distance/mod.rs"]
mod tables;

use mercs2_core::glam::Vec3;
use mercs2_engine::camera::{collision_cast, CameraCasts, CameraRayHit, CastFrame, CastGlobals, FollowedActor, HavokCameraCasts, Occluder};

/// The port's world rays and the exe's followed-actor answers (the headless run holds no followed boat or
/// hero), each world ray's answer kept.
struct PortRays<'a> {
    world: HavokCameraCasts<'a>,
    row: &'a tables::Row,
    followed: usize,
    hits: Vec<Option<CameraRayHit>>,
}

impl CameraCasts for PortRays<'_> {
    fn world(&mut self, aabb: (Vec3, Vec3), from: Vec3, to: Vec3) -> Result<Option<CameraRayHit>, String> {
        let hit = self.world.world(aabb, from, to)?;
        self.hits.push(hit);
        Ok(hit)
    }

    fn followed(&mut self, _from: Vec3, _to: Vec3) -> Result<Option<f32>, String> {
        let j = self.followed;
        self.followed += 1;
        Ok((self.row.i(&format!("aal{j}")) == 1).then(|| self.row.f(&format!("afrac{j}"))))
    }
}

/// G3c through the port's world: capture `capture`'s camera (`gate_data/camera_collision/capture_rays.tsv`,
/// `FUN_007112E0` executed whole on the capture with its real casts) cast through the port's Havok world at
/// the capture's viewer, run `name` ([`run`], every body flushed in), with the exe's mask, ignore list and
/// AABB cache: each of the nine rays hits or misses as the exe's did, at the same point, and the clear
/// distance, flag, out and occluder are the exe's. Returns the number of bodies in the port's broadphase.
fn camera_rays_through_the_port(name: &str, capture: &str) -> usize {
    let CaptureRun { ops, .. } = run(name);
    let audio = Rc::new(RefCell::new(mercs2_engine::audio::AudioEngine::default()));
    let mut rt = mercs2_engine::runtime::GameRuntime::new(audio, Rc::new(RefCell::new(mercs2_engine::ai::AiWorld::new())), Rc::new(RefCell::new(mercs2_engine::population::PopulationWorld::new())));
    rt.apply_havok_ops(ops).unwrap_or_else(|e| panic!("{name}: {e}"));
    rt.havok_game.flush(&mut rt.havok);
    let bodies = rt.havok.broadphase().nodes().iter().skip(1).filter(|n| n.handle.is_some()).count();
    let rows = tables::rows("../camera_collision/capture_rays.tsv");
    let r = rows.iter().find(|r| r.s("capture") == capture).unwrap_or_else(|| panic!("capture_rays.tsv has no row {capture}"));
    let v = |x: &str, y: &str, z: &str| Vec3::new(r.f(x), r.f(y), r.f(z));
    let frame = CastFrame { eye: v("ex", "ey", "ez"), focus: v("fx", "fy", "fz"), rotation: [r.f("qx"), r.f("qy"), r.f("qz"), r.f("qw")], near_diagonal: r.f("w"), near_height: r.f("h") };
    let keys: Vec<u32> = r.s("keys").split(',').map(|k| u32::from_str_radix(k, 16).unwrap_or_else(|e| panic!("{capture}: key {k}: {e}"))).collect();
    let mask = u32::from_str_radix(r.s("masks"), 16).unwrap_or_else(|e| panic!("{capture}: {e}"));
    let actor = FollowedActor { kind: if r.i("human") == 1 { 1 } else { 0 }, box_min: v("bnx", "bny", "bnz"), box_max: v("bxx", "bxy", "bxz") };
    let mut occluder = Occluder { cached: r.i("cflag") == 1, point: v("cx", "cy", "cz") };
    let world = HavokCameraCasts::new(&mut rt.havok, &rt.havok_game, mask, &keys, &[]);
    let mut casts = PortRays { world, row: r, followed: 0, hits: Vec::new() };
    let got = collision_cast(&frame, &mut occluder, Some(&actor), &CastGlobals::CAPTURED, &mut casts).unwrap_or_else(|e| panic!("{name}: {e}"));
    let bits = |p: Vec3| [p.x.to_bits(), p.y.to_bits(), p.z.to_bits()];
    for (i, hit) in casts.hits.iter().enumerate() {
        let exe = r.i(&format!("al{i}")) == 1;
        assert_eq!(hit.is_some(), exe, "{name}: ray {i} hits in the port: {hit:?}, in the exe: {exe}");
        if let Some(h) = hit {
            assert_eq!(bits(h.point), bits(v(&format!("p{i}x"), &format!("p{i}y"), &format!("p{i}z"))), "{name}: ray {i}'s point");
        }
    }
    assert_eq!(casts.hits.len(), 9, "{name}: rays");
    assert_eq!(got.clear.to_bits(), r.bits("ret"), "{name}: clear");
    assert_eq!(got.inside, r.i("hit") == 1, "{name}: hit");
    assert_eq!(got.out.to_bits(), r.bits("out"), "{name}: out");
    assert_eq!((occluder.cached, bits(occluder.point)), (r.i("oflag") == 1, bits(v("ox", "oy", "oz"))), "{name}: occluder");
    bodies
}

/// The new game: the boat camera's nine rays through the port's world.
#[test]
fn the_new_game_camera_rays_through_the_port() {
    let bodies = camera_rays_through_the_port("new_game", "20261103_new-game-first-mission-start");
    println!("[camera-capture] new game: {bodies} bodies in the port's broadphase");
}

/// The clean load at the PMC headquarters: the on-foot camera's nine rays through the port's world.
#[test]
fn the_clean_load_camera_rays_through_the_port() {
    let bodies = camera_rays_through_the_port("clean_load", "20261021_clean-load-chris-jacobs-7-percent");
    println!("[camera-capture] clean load: {bodies} bodies in the port's broadphase");
}

/// The clean load at the PMC headquarters: 54 entities in both worlds and 5 terrain owners only in the
/// Havok world; 61 Havok bodies.
#[test]
fn the_clean_load_census_of_the_havok_world_and_the_soup() {
    let (categories, layers) = census("clean_load");
    let want: BTreeMap<&str, usize> = [("Havok bodies and soup triangles", 54), ("terrain cells: Havok only (the soup's ground is the heightfield)", 5)].into_iter().collect();
    assert_eq!(categories, want);
    assert_eq!(layers, [(0, 1), (1, 5), (3, 31), (18, 24)].into_iter().collect());
}
