//! The seat-weapon half of the vehicle input mapper (`mercs2_vehicle::controls::InputMapper`: the detach `0x697300`, the
//! attach `0x6973B0`, the pick `0x6974A0`, the leave `0x697710`) against the exe's own bytes. The specs
//! (`tests/fn_vectors/`) stand recording stubs in for the callees that are [`MapperHost`] methods; the walk of the
//! `ControllerWeapon` container `0x6499F0` / `0x649A80` runs as the exe's code. Each test runs the port's method on the
//! case's inputs and compares, per returned row: the calls made out of the function (which one, its arguments, in order),
//! the mapper's object block and the rider's inventory block, bit for bit.
//!
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --dump
//! <mid-mission.dmp> --out tests/fn_vectors/<name>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_vehicle::controls::{ControllerWeaponRow, DoorCommand, InputMapper, MapperHost, MapperRecord, RiderInventory};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    const CONTROLLER_WEAPON: u32 = 0x00DF_7D88;
    const DOOR: u32 = 0x00DF_7588;
    const LINK: u32 = 0x00DF_9110;
    const INVENTORY: u32 = 0x017B_F3D8;
    const OWNER_GUID: u32 = 0x017B_F158;
    /// The template parents' table the walk reads at its end.
    const TEMPLATE: u32 = 0x017C_02D8;

    /// The stubs, by the index the specs list them in.
    const LOOKUP: u32 = 0;
    const SINK: u32 = 1;
    const DOOR_RING: u32 = 2;
    const INVENTORY_LOOKUP: u32 = 3;
    const RELEASE: u32 = 4;
    const SET_OWNER: u32 = 5;
    const LINKED: u32 = 6;
    const WEAPON_RECORD: u32 = 7;
    const PLAYER: u32 = 8;

    /// Per stub: the argument words, and the bytes recorded behind the first (0: none).
    const SHAPE: [(usize, usize); 9] = [(3, 0), (1, 24), (1, 13), (2, 0), (3, 0), (2, 0), (3, 0), (1, 0), (1, 0)];

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case, after checking that all `n` returned.
    pub fn rows(v: &Vectors, n: usize) -> &[Case] {
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returns");
        assert_eq!(v.cases.len(), n, "rows");
        &v.cases
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    fn put(b: &mut [u8], at: usize, w: u32) {
        b[at..at + 4].copy_from_slice(&w.to_le_bytes());
    }

    /// One call out of the function: the stub, and its argument words, or the record's bytes for the two that take a
    /// pointer (the pointer itself is the emulator's address and is not compared).
    #[derive(Debug, PartialEq, Eq)]
    pub struct Call {
        stub: u32,
        words: Vec<u32>,
        bytes: Vec<u8>,
    }

    fn call(stub: u32, words: &[u32]) -> Call {
        Call { stub, words: words.to_vec(), bytes: Vec::new() }
    }

    /// The `calls` capture of a row, without the walk's template lookup (the walk is the host's).
    pub fn exe_calls(c: &Case) -> Vec<Call> {
        let b = &c.outputs[0];
        let count = word(b, 0) as usize;
        assert!(count <= 64, "case {}: {count} calls", c.index);
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..count {
            let stub = word(b, at);
            at += 8;
            let (n, bytes) = SHAPE[stub as usize];
            let mut words: Vec<u32> = (0..n).map(|i| word(b, at + 4 * i)).collect();
            at += 4 * n;
            let record = b[at..at + bytes].to_vec();
            at += bytes;
            if bytes != 0 {
                words.clear();
            }
            if !(stub == INVENTORY_LOOKUP && words[1] == TEMPLATE) {
                out.push(Call { stub, words, bytes: record });
            }
        }
        assert_eq!(at, b.len(), "case {}: the calls capture is read whole", c.index);
        out
    }

    /// The world one row's host answers from, and what it was asked.
    #[derive(Default)]
    pub struct World {
        pub calls: Vec<Call>,
        /// The record `0x649440` answers on either container; `None` where the spec's stub answers 0.
        pub row: Option<ControllerWeaponRow>,
        /// What the walk yields.
        pub walk: Vec<(u32, ControllerWeaponRow)>,
        /// What `0x538E40` answers.
        pub child: u32,
        /// The inventory block, `None` where the spec's stub answers 0.
        pub inventory: Option<Vec<u8>>,
        pub networked: bool,
        /// The weapon records' `+0x18` in the order the stub hands them out; `None` where it answers no record.
        pub records: Vec<Option<u32>>,
        /// The Players relation of the case: character to player key.
        pub players: Vec<(u32, u32)>,
        /// The `+0x20` of the player `0x6CDBF0` answers.
        pub character: u32,
    }

    impl MapperHost for World {
        fn post_record(&mut self, r: MapperRecord) {
            let mut bytes = Vec::new();
            for w in [r.target, r.key, r.kind, r.scale.to_bits(), r.zero[0].to_bits(), r.zero[1].to_bits()] {
                bytes.extend_from_slice(&w.to_le_bytes());
            }
            self.calls.push(Call { stub: SINK, words: Vec::new(), bytes });
        }
        fn controller_weapon(&mut self, owner: u32, name: u32) -> Option<ControllerWeaponRow> {
            self.calls.push(call(LOOKUP, &[CONTROLLER_WEAPON, name, owner]));
            self.row
        }
        fn controller_weapons(&mut self, _owner: u32) -> Vec<(u32, ControllerWeaponRow)> {
            self.walk.clone()
        }
        fn has_door(&mut self, vehicle: u32, name: u32) -> bool {
            self.calls.push(call(LOOKUP, &[DOOR, name, vehicle]));
            self.row.is_some()
        }
        fn linked_child(&mut self, parent: u32, name: u32) -> u32 {
            self.calls.push(call(LINKED, &[LINK, name, parent]));
            self.child
        }
        fn set_weapon_owner(&mut self, weapon: u32, owner: u32) {
            self.calls.push(call(SET_OWNER, &[weapon, owner]));
        }
        fn rider_inventory(&mut self, rider: u32) -> Option<RiderInventory> {
            self.calls.push(call(INVENTORY_LOOKUP, &[rider, INVENTORY]));
            self.inventory.as_ref().map(|b| RiderInventory { in_use: word(b, 0x20), seat_weapon: word(b, 8) })
        }
        fn set_seat_weapon(&mut self, _rider: u32, weapon: u32) {
            put(self.inventory.as_mut().expect("a write into a record the lookup gave"), 8, weapon);
        }
        fn release_trigger(&mut self, weapon: u32) {
            self.calls.push(call(RELEASE, &[weapon, (-1.0f32).to_bits(), 0]));
        }
        fn post_door(&mut self, d: DoorCommand) {
            let mut bytes = Vec::new();
            for w in [d.kind, d.vehicle, d.name] {
                bytes.extend_from_slice(&w.to_le_bytes());
            }
            bytes.push(0);
            self.calls.push(Call { stub: DOOR_RING, words: Vec::new(), bytes });
        }
        fn networked(&self) -> bool {
            self.networked
        }
        fn weapon_owner(&mut self, weapon: u32) -> u32 {
            self.calls.push(call(WEAPON_RECORD, &[weapon]));
            match self.records.remove(0) {
                Some(owner) => owner,
                None => {
                    self.calls.push(call(INVENTORY_LOOKUP, &[weapon, OWNER_GUID]));
                    self.inventory.as_ref().map_or(0, |b| word(b, 0))
                }
            }
        }
        fn player_character(&mut self, character: u32) -> Option<u32> {
            let key = self.players.iter().find(|(c, _)| *c == character)?.1;
            self.calls.push(call(PLAYER, &[key]));
            Some(self.character)
        }
        fn hint_entity(&mut self, _key: u32) -> u32 {
            0
        }
        fn prompt_context(&self) -> u32 {
            0
        }
        fn remove_prompt(&mut self, _context: u32, _entity: u32, _kind: u32) {
            unreachable!("the specs have no prompt object")
        }
        fn owner_entity(&mut self, _owner: u32) -> u32 {
            unreachable!("no constructor runs here")
        }
        fn send_window_message(&mut self, _mapper: &InputMapper, _offset: u32) {
            unreachable!("no tank case here")
        }
    }

    /// The port's mapper read from the exe object's block.
    pub fn mapper_from(b: &[u8]) -> InputMapper {
        InputMapper {
            owner: word(b, 4),
            hint_timer: f32::from_bits(word(b, 8)),
            hint_key: word(b, 0xC),
            hint_active: b[0x10] != 0,
            entity: word(b, 0x14),
            key: word(b, 0x18),
            weapon_name: word(b, 0x1C),
            weapon: word(b, 0x20),
            byte_24: b[0x24] != 0,
            ..InputMapper::default()
        }
    }

    /// The block the exe leaves: the input block with the mapper's fields written back (a set byte keeps its value).
    pub fn write_back(block: &[u8], m: &InputMapper) -> Vec<u8> {
        let mut out = block.to_vec();
        put(&mut out, 4, m.owner);
        put(&mut out, 8, m.hint_timer.to_bits());
        put(&mut out, 0xC, m.hint_key);
        put(&mut out, 0x14, m.entity);
        put(&mut out, 0x18, m.key);
        put(&mut out, 0x1C, m.weapon_name);
        put(&mut out, 0x20, m.weapon);
        for (at, set) in [(0x10, m.hint_active), (0x24, m.byte_24)] {
            out[at] = match (set, block[at]) {
                (false, _) => 0,
                (true, 0) => 1,
                (true, was) => was,
            };
        }
        out
    }

    /// The walk over the specs' container: the owner's rows in slot order, each name once. `keys`, `names` and `rows`
    /// are the spec's blocks, four slots of them.
    pub fn walk(owner: u32, keys: &[u8], names: &[u8], rows: &[u8], slots: usize) -> Vec<(u32, ControllerWeaponRow)> {
        let mut out: Vec<(u32, ControllerWeaponRow)> = Vec::new();
        for i in 0..slots {
            let name = word(names, 4 * i);
            if word(keys, 4 * i) == owner && !out.iter().any(|(n, _)| *n == name) {
                out.push((name, ControllerWeaponRow { key: word(rows, 12 * i + 4), priority: word(rows, 12 * i + 8) as i32 }));
            }
        }
        out
    }

    pub fn row_of(block: &[u8]) -> Option<ControllerWeaponRow> {
        Some(ControllerWeaponRow { key: word(block, 4), priority: word(block, 8) as i32 })
    }
}

use mercs2_formats::fn_vectors::Case;
use mercs2_vehicle::controls::InputMapper;
use support::{exe_calls, load, mapper_from, row_of, rows, walk, word, write_back, World};

/// Compares the calls, the object block (input `this`) and, where the spec captures it, the inventory block. The fields
/// none of these functions writes keep what [`mapper_from`] gave them.
fn check(c: &Case, block: &[u8], m: &InputMapper, world: &World) {
    assert_eq!((m.vtable, m.flags_25, m.timer_28.to_bits(), m.byte_2c), (0, [false; 3], 0, false), "case {}", c.index);
    assert_eq!(world.calls, exe_calls(c), "case {} calls", c.index);
    assert_eq!(write_back(block, m), c.outputs[1], "case {} object block", c.index);
    if let Some(out) = c.outputs.get(2) {
        assert_eq!(world.inventory.as_ref(), Some(out), "case {} inventory block", c.index);
    }
}

/// `0x697300` with `0x697317`, `InputMapper::detach`: every returned row of the two specs.
#[test]
fn fn_00697300_detach() {
    let full = load(include_str!("fn_vectors/00697300.vec"), "0x00697300");
    for c in rows(&full, 10) {
        let block = &c.inputs[0];
        let mut m = mapper_from(block);
        let mut w = World { row: row_of(&c.inputs[2]), inventory: Some(c.inputs[3].clone()), ..World::default() };
        m.detach(word(&c.inputs[1], 0), &mut w);
        check(c, block, &m, &w);
    }
    let none = load(include_str!("fn_vectors/00697300_none.vec"), "0x00697300");
    for c in rows(&none, 4) {
        let block = &c.inputs[0];
        let mut m = mapper_from(block);
        let mut w = World::default();
        m.detach(word(&c.inputs[1], 0), &mut w);
        check(c, block, &m, &w);
    }
}

/// `0x6973B0`, `InputMapper::attach`: every returned row of the four specs (everything answers; no record; no weapon;
/// no inventory).
#[test]
fn fn_006973b0_attach() {
    let run = |c: &Case, mut w: World| {
        let block = &c.inputs[0];
        let mut m = mapper_from(block);
        m.attach(word(&c.inputs[1], 0), word(&c.inputs[2], 0), &mut w);
        check(c, block, &m, &w);
    };
    let full = load(include_str!("fn_vectors/006973b0.vec"), "0x006973b0");
    for c in rows(&full, 8) {
        run(c, World { row: row_of(&c.inputs[3]), child: 0x2222, inventory: Some(c.inputs[4].clone()), ..World::default() });
    }
    let no_row = load(include_str!("fn_vectors/006973b0_norow.vec"), "0x006973b0");
    for c in rows(&no_row, 3) {
        run(c, World { child: 0x2222, inventory: Some(c.inputs[3].clone()), ..World::default() });
    }
    let no_gun = load(include_str!("fn_vectors/006973b0_nogun.vec"), "0x006973b0");
    for c in rows(&no_gun, 2) {
        run(c, World { row: row_of(&c.inputs[3]), inventory: Some(c.inputs[4].clone()), ..World::default() });
    }
    let no_inventory = load(include_str!("fn_vectors/006973b0_noinv.vec"), "0x006973b0");
    for c in rows(&no_inventory, 2) {
        run(c, World { row: row_of(&c.inputs[3]), child: 0x2222, ..World::default() });
    }
}

/// `0x697710`, `InputMapper::leave`: every returned row. The hint record's prompt calls are `fnv_w_mapper.rs`'s
/// `0x698680`; here the active byte it clears is compared.
#[test]
fn fn_00697710_leave() {
    let v = load(include_str!("fn_vectors/00697710.vec"), "0x00697710");
    for c in rows(&v, 7) {
        let block = &c.inputs[0];
        let mut m = mapper_from(block);
        let mut w = World { row: row_of(&c.inputs[2]), inventory: Some(c.inputs[3].clone()), ..World::default() };
        m.leave(word(&c.inputs[1], 0), &mut w);
        check(c, block, &m, &w);
    }
}

/// `0x6974A0`, `InputMapper::next_weapon`, outside a network session: every returned row.
#[test]
fn fn_006974a0_next_weapon() {
    let v = load(include_str!("fn_vectors/006974a0.vec"), "0x006974a0");
    let mut taken = std::collections::BTreeSet::new();
    let mut nothing = 0;
    for c in rows(&v, 15) {
        let [block, rider, cur, inv, _, keys, _, names, _, table, ..] = &c.inputs[..] else { panic!("case {}: inputs", c.index) };
        let mut m = mapper_from(block);
        let before = m.weapon_name;
        let mut w = World {
            row: row_of(cur),
            walk: walk(m.owner, keys, names, table, 4),
            child: 0x2222,
            inventory: Some(inv.clone()),
            ..World::default()
        };
        m.next_weapon(word(rider, 0), &mut w);
        check(c, block, &m, &w);
        if w.walk.is_empty() {
            assert_eq!(m.weapon_name, before);
            nothing += 1;
        } else {
            taken.insert(m.weapon_name);
        }
    }
    assert!(nothing > 0 && taken.len() >= 3, "{nothing} empty walks, {taken:?}");
}

/// `0x6974A0`, `InputMapper::next_weapon`, when `0x649440` finds no record: a held name counts as priority 0
/// (`0x24886CA`). Every returned row.
#[test]
fn fn_006974a0_next_weapon_norow() {
    let v = load(include_str!("fn_vectors/006974a0_norow.vec"), "0x006974a0");
    for c in rows(&v, 5) {
        let [block, rider, _, inv, _, keys, _, names, _, table, ..] = &c.inputs[..] else { panic!("case {}: inputs", c.index) };
        let mut m = mapper_from(block);
        let mut w = World { walk: walk(m.owner, keys, names, table, 4), child: 0x2222, inventory: Some(inv.clone()), ..World::default() };
        m.next_weapon(word(rider, 0), &mut w);
        check(c, block, &m, &w);
    }
}

/// `0x6974A0`, `InputMapper::next_weapon`, in a network session: every returned row; a weapon whose owner is a player's
/// character is passed over.
#[test]
fn fn_006974a0_next_weapon_net() {
    let v = load(include_str!("fn_vectors/006974a0_net.vec"), "0x006974a0");
    let mut taken = std::collections::BTreeSet::new();
    for c in rows(&v, 7) {
        let [block, rider, cur, inv, record, player, relation, values, rkeys, _, _, keys, _, names, _, table, ..] = &c.inputs[..] else {
            panic!("case {}: inputs", c.index)
        };
        let mut m = mapper_from(block);
        let count = word(relation, 0xC) as usize;
        assert!(count <= 2, "case {}: {count} relation keys", c.index);
        let owned = Some(word(record, 0x18));
        let mut w = World {
            row: row_of(cur),
            walk: walk(m.owner, keys, names, table, 4),
            child: 0x2222,
            inventory: Some(inv.clone()),
            networked: true,
            records: vec![None, owned, None, owned],
            players: (0..count).map(|i| (word(rkeys, 4 * i), word(values, 4 * i))).collect(),
            character: word(player, 0x20),
            ..World::default()
        };
        m.next_weapon(word(rider, 0), &mut w);
        check(c, block, &m, &w);
        taken.insert(m.weapon_name);
    }
    assert!(taken.len() >= 2, "{taken:?}");
}

/// `0x699A90`, `InputMapper::slot4`, with `0x6974A0` and `0x6973B0` run as the exe's code: every returned row, so the
/// argument Enter passes on is the rider of every call it leads to.
#[test]
fn fn_00699a90_slot4_takes_a_weapon() {
    let v = load(include_str!("fn_vectors/00699a90_seat.vec"), "0x00699a90");
    for c in rows(&v, 3) {
        let [block, rider, cur, inv, _, keys, _, names, _, table, ..] = &c.inputs[..] else { panic!("case {}: inputs", c.index) };
        let mut m = mapper_from(block);
        let mut w =
            World { row: row_of(cur), walk: walk(m.owner, keys, names, table, 1), child: 0x2222, inventory: Some(inv.clone()), ..World::default() };
        m.slot4(word(rider, 0), &mut w);
        check(c, block, &m, &w);
        assert_eq!(m.weapon_name, 0x100, "case {}", c.index);
    }
}
