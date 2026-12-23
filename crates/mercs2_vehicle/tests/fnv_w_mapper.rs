//! The lane `w_mapper` functions of the vehicle input mapper object (`mercs2_vehicle::controls::InputMapper`), against the
//! exe's own bytes: each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), builds the port's mapper from the case's object block, runs the port's own
//! method and compares the object block and every call the exe made out of the function (the stubbed `0x53C7F0` sink and
//! `0x6974A0` update), bit for bit.
//!
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out
//! tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_core::physical_link::KeyIndex;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_vehicle::controls::{ControllerWeaponRow, DoorCommand, InputMapper, MapperHost, MapperRecord, RiderInventory};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    /// The port's mapper read from the exe object's block: `+8` timer, `+0xC` hint key, `+0x10` active byte, `+0x14`
    /// entity, `+0x18` key.
    pub fn mapper_from(block: &[u8]) -> InputMapper {
        InputMapper {
            owner: word(block, 4),
            hint_timer: f32::from_bits(word(block, 8)),
            hint_key: word(block, 0xC),
            hint_active: block[0x10] != 0,
            entity: word(block, 0x14),
            key: word(block, 0x18),
            ..InputMapper::default()
        }
    }

    /// The block the exe leaves: the input block with the fields the mapper holds written back (the active byte is only
    /// written as 1 when it was clear).
    pub fn write_back(block: &[u8], m: &InputMapper) -> Vec<u8> {
        let mut out = block.to_vec();
        out[8..12].copy_from_slice(&m.hint_timer.to_bits().to_le_bytes());
        out[0xC..0x10].copy_from_slice(&m.hint_key.to_le_bytes());
        out[0x10] = if m.hint_active { if block[0x10] != 0 { block[0x10] } else { 1 } } else { 0 };
        out[0x14..0x18].copy_from_slice(&m.entity.to_le_bytes());
        out[0x18..0x1C].copy_from_slice(&m.key.to_le_bytes());
        out
    }

    /// A record's 24 bytes as the exe lays it out.
    pub fn record_bytes(r: &MapperRecord) -> Vec<u8> {
        let mut b = Vec::new();
        for w in [r.target, r.key, r.kind, r.scale.to_bits(), r.zero[0].to_bits(), r.zero[1].to_bits()] {
            b.extend_from_slice(&w.to_le_bytes());
        }
        b
    }

    /// What the mapper's host saw: the records posted, and the owners whose weapon records `0x6974A0` walked.
    #[derive(Default)]
    pub struct Recorder {
        pub records: Vec<MapperRecord>,
        pub walks: Vec<u32>,
        /// The relation `0xDF9BE0` of the case (keys, buckets) and its value array.
        pub relation: Option<(KeyIndex, Vec<u32>)>,
        pub context: u32,
        pub removed: Vec<(u32, u32, u32)>,
    }

    impl Recorder {
        /// The host the hint specs describe: the global block `tab` at `0xDF9BD4` (count at `+0xC`, bucket count at
        /// `+0x14`, values at `+0x2C`, keys at `+0x3C`, buckets at `+0x4C`) and the context word.
        pub fn with_relation(tab: &[u8], context: u32) -> Recorder {
            let count = word(tab, 0xC) as usize;
            let buckets = word(tab, 0x14) as usize;
            // Both counts come from the vectors row and size a list: the specs' table has room for 3 keys and 4 buckets.
            assert!(count <= 3 && buckets <= 4, "relation counts {count} keys, {buckets} buckets");
            let keys = (0..count).map(|i| word(tab, 0x3C + 4 * i)).collect();
            let slots = (0..buckets).map(|i| word(tab, 0x4C + 4 * i) as i32).collect();
            let values = (0..4).map(|i| word(tab, 0x2C + 4 * i)).collect();
            Recorder { relation: Some((KeyIndex::from_state(keys, slots), values)), context, ..Recorder::default() }
        }
    }

    impl MapperHost for Recorder {
        fn post_record(&mut self, record: MapperRecord) {
            self.records.push(record);
        }
        /// The mapper's owner has no weapon record here, so `0x6974A0` walks and writes nothing.
        fn controller_weapons(&mut self, owner: u32) -> Vec<(u32, ControllerWeaponRow)> {
            self.walks.push(owner);
            Vec::new()
        }
        fn controller_weapon(&mut self, _owner: u32, _name: u32) -> Option<ControllerWeaponRow> {
            unreachable!("no case here holds a weapon")
        }
        fn has_door(&mut self, _vehicle: u32, _name: u32) -> bool {
            unreachable!("no case here attaches")
        }
        fn linked_child(&mut self, _parent: u32, _name: u32) -> u32 {
            unreachable!("no case here has a record")
        }
        fn set_weapon_owner(&mut self, _weapon: u32, _owner: u32) {
            unreachable!("no case here attaches")
        }
        fn rider_inventory(&mut self, _rider: u32) -> Option<RiderInventory> {
            unreachable!("no case here holds a weapon")
        }
        fn set_seat_weapon(&mut self, _rider: u32, _weapon: u32) {
            unreachable!("no case here attaches")
        }
        fn release_trigger(&mut self, _weapon: u32) {
            unreachable!("no case here holds a weapon")
        }
        fn post_door(&mut self, _command: DoorCommand) {
            unreachable!("no case here attaches")
        }
        fn networked(&self) -> bool {
            unreachable!("no case here has a record")
        }
        fn weapon_owner(&mut self, _weapon: u32) -> u32 {
            unreachable!("no case here has a record")
        }
        fn player_character(&mut self, _character: u32) -> Option<u32> {
            unreachable!("no case here has a record")
        }
        fn hint_entity(&mut self, key: u32) -> u32 {
            let Some((index, values)) = &self.relation else { return 0 };
            match index.probe(key, None) {
                Some(b) => values[index.slots()[b] as usize],
                None => 0,
            }
        }
        fn prompt_context(&self) -> u32 {
            self.context
        }
        fn remove_prompt(&mut self, context: u32, entity: u32, kind: u32) {
            self.removed.push((context, entity, kind));
        }
        fn owner_entity(&mut self, owner: u32) -> u32 {
            self.hint_entity(owner)
        }
        fn send_window_message(&mut self, _mapper: &InputMapper, _offset: u32) {}
    }
}

use mercs2_vehicle::controls::InputMapper;
use support::{load, mapper_from, record_bytes, returned, word, write_back, Recorder};

/// The `calls` capture: a u32 count, then per call the stub's index, the return address into the function, the stub's
/// argument words (the `ecx` pointer of the record stub, then the record's 24 bytes behind it).
fn check_record_calls(c: &mercs2_formats::fn_vectors::Case, rec: &Recorder, return_of_kind: impl Fn(u32) -> u32) {
    let calls = &c.outputs[0];
    assert_eq!(word(calls, 0) as usize, rec.records.len(), "case {} calls of 0x53C7F0", c.index);
    for (k, r) in rec.records.iter().enumerate() {
        let at = 4 + k * 36;
        assert_eq!(word(calls, at), 0, "case {} stub", c.index);
        assert_eq!(word(calls, at + 4), return_of_kind(r.kind), "case {} call {k} return address", c.index);
        assert_eq!(&calls[at + 12..at + 36], &record_bytes(r)[..], "case {} call {k} record", c.index);
    }
}

/// The prompt-removal calls of a hint case against the exe's `calls` capture: the stub's index, the return address into the
/// function, then the stub's three stack words (context, entity, kind).
fn check_prompt_calls(c: &mercs2_formats::fn_vectors::Case, rec: &Recorder, ret: u32) {
    let calls = &c.outputs[0];
    assert_eq!(word(calls, 0) as usize, rec.removed.len(), "case {} calls of 0x4B2BA0", c.index);
    for (k, (context, entity, kind)) in rec.removed.iter().enumerate() {
        let at = 4 + 20 * k;
        assert_eq!(word(calls, at), 0, "case {} stub", c.index);
        assert_eq!(word(calls, at + 4), ret, "case {} call {k} return address", c.index);
        assert_eq!([word(calls, at + 8), word(calls, at + 12), word(calls, at + 16)], [*context, *entity, *kind], "case {} call {k}", c.index);
    }
}

fn hint_mapper(rec: &[u8]) -> InputMapper {
    InputMapper { hint_timer: f32::from_bits(word(rec, 0)), hint_key: word(rec, 4), hint_active: rec[8] != 0, ..InputMapper::default() }
}

/// `0x698680`, `InputMapper::expire_hint`: every returned row is compared: the hint record the exe leaves (the active byte
/// cleared, the timer and key untouched) and the `0x4B2BA0` call (context, entity of the key's row through the relation, kind
/// `0xF`) the exe makes or does not.
#[test]
fn fn_00698680_expire_hint() {
    let v = load(include_str!("fn_vectors/00698680.vec"), "0x00698680");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (15, 0));
    let (mut removed, mut skipped) = (0, 0);
    for c in ok {
        let block = &c.inputs[0];
        let mut m = hint_mapper(block);
        let mut rec = Recorder::with_relation(&c.inputs[2], word(&c.inputs[1], 0));
        m.expire_hint(&mut rec);
        check_prompt_calls(c, &rec, 0x0069_86D5);
        // The port item leaves the timer and the key alone, as the exe does.
        assert_eq!([m.hint_timer.to_bits(), m.hint_key], [word(block, 0), word(block, 4)], "case {}", c.index);
        let mut want = block.clone();
        want[8] = u8::from(m.hint_active);
        assert_eq!(c.outputs[1], want, "case {} hint record", c.index);
        if rec.removed.is_empty() {
            skipped += 1;
        } else {
            removed += 1;
        }
    }
    assert!(removed > 0 && skipped > 0);
}

/// `0x6986E0`, `InputMapper::tick_hint`: every returned row is compared: the timer the exe stores (nothing stored when it
/// was not above 0) and the `0x4B2BA0` call.
#[test]
fn fn_006986e0_tick_hint() {
    let v = load(include_str!("fn_vectors/006986e0.vec"), "0x006986e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (15, 0));
    let (mut removed, mut kept) = (0, 0);
    for c in ok {
        let block = &c.inputs[0];
        let dt = f32::from_bits(word(&c.inputs[1], 0));
        let mut m = hint_mapper(&[block.as_slice(), &[1]].concat());
        let mut rec = Recorder::with_relation(&c.inputs[3], word(&c.inputs[2], 0));
        m.tick_hint(dt, &mut rec);
        check_prompt_calls(c, &rec, 0x0069_873E);
        // The port item leaves the key and the active byte alone. (The byte appended above sits past the block: the
        // active byte the port reads is the block's own byte 8.)
        assert_eq!((m.hint_active, m.hint_key), (block[8] != 0, word(block, 4)), "case {}", c.index);
        let mut want = block.clone();
        want[0..4].copy_from_slice(&m.hint_timer.to_bits().to_le_bytes());
        assert_eq!(c.outputs[1], want, "case {} hint record", c.index);
        if rec.removed.is_empty() {
            kept += 1;
        } else {
            removed += 1;
        }
    }
    assert!(removed > 0 && kept > 0);
}

/// `0x6971E0`, `InputMapper::new`: every returned row is compared: the whole 0x30-byte object the exe leaves (the vtable,
/// the owner, the entity the relation names, every cleared field, and `+8`, `+0xC` left as they were).
#[test]
fn fn_006971e0_new() {
    let v = load(include_str!("fn_vectors/006971e0.vec"), "0x006971e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (8, 0));
    let (mut found, mut missed) = (0, 0);
    for c in ok {
        let block = &c.inputs[0];
        let owner = word(&c.inputs[1], 0);
        let mut rec = Recorder::with_relation(&c.inputs[2], 0);
        let m = InputMapper::new(owner, &mut rec);
        let mut want = block.clone();
        let mut put = |at: usize, w: u32| want[at..at + 4].copy_from_slice(&w.to_le_bytes());
        put(0, m.vtable);
        put(4, m.owner);
        put(0x14, m.entity);
        put(0x18, m.key);
        put(0x1C, m.weapon_name);
        put(0x20, m.weapon);
        put(0x28, m.timer_28.to_bits());
        want[0x10] = u8::from(m.hint_active);
        want[0x24] = u8::from(m.byte_24);
        want[0x25..0x28].copy_from_slice(&m.flags_25.map(u8::from));
        want[0x2C] = u8::from(m.byte_2c);
        assert_eq!(c.outputs[0], want, "case {} object", c.index);
        if m.entity == 0 {
            missed += 1;
        } else {
            found += 1;
        }
    }
    assert!(found > 0 && missed > 0);
}

/// `0x697250`, `InputMapper::clear_key`: every returned row is compared: the object block (the key cleared) and the record
/// the exe posts through `0x53C7F0` (none when the key is 0).
#[test]
fn fn_00697250_clear_key() {
    let v = load(include_str!("fn_vectors/00697250.vec"), "0x00697250");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (36, 0));
    let (mut posted, mut quiet) = (0, 0);
    for c in ok {
        let block = &c.inputs[0];
        let mut m = mapper_from(block);
        let mut rec = Recorder::default();
        m.clear_key(&mut rec);
        check_record_calls(c, &rec, |kind| {
            assert_eq!(kind, 4);
            0x0069_7291
        });
        assert_eq!(c.outputs[1], write_back(block, &m), "case {} object block", c.index);
        if rec.records.is_empty() {
            quiet += 1;
        } else {
            posted += 1;
        }
    }
    assert!(posted > 0 && quiet > 0, "both branches: {posted} posted, {quiet} quiet");
}

/// `0x6972A0`, `InputMapper::set_key`: every returned row is compared: the object block and the posted records in order
/// (the kind-4 record of the old key, its return address in `0x697250`, then the kind-3 record of the new one).
#[test]
fn fn_006972a0_set_key() {
    let v = load(include_str!("fn_vectors/006972a0.vec"), "0x006972a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (36, 0));
    let mut seen = [0usize; 4];
    for c in ok {
        let block = &c.inputs[0];
        let new_key = word(&c.inputs[1], 0);
        let mut m = mapper_from(block);
        let had_old = m.key != 0;
        let mut rec = Recorder::default();
        m.set_key(new_key, &mut rec);
        check_record_calls(c, &rec, |kind| match kind {
            4 => 0x0069_7291,
            3 => 0x0069_72F1,
            k => panic!("kind {k}"),
        });
        assert_eq!(c.outputs[1], write_back(block, &m), "case {} object block", c.index);
        seen[usize::from(had_old) * 2 + usize::from(new_key != 0)] += 1;
    }
    assert!(seen.iter().all(|&n| n > 0), "all four old/new combinations reached: {seen:?}");
}

/// `0x699A90`, `InputMapper::slot4`: every returned row is compared: the object block (the hint record armed when its
/// byte was clear) and the one call of `0x6974A0`, seen here as the walk of the mapper's owner. The argument it passes on
/// is compared in `fnv_w_seat.rs`, where `0x6974A0` runs whole.
#[test]
fn fn_00699a90_slot4() {
    let v = load(include_str!("fn_vectors/00699a90.vec"), "0x00699a90");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (25, 0));
    let (mut armed, mut kept) = (0, 0);
    for c in ok {
        let block = &c.inputs[0];
        let arg = word(&c.inputs[1], 0);
        let mut m = mapper_from(block);
        let was_active = m.hint_active;
        let mut rec = Recorder::default();
        m.slot4(arg, &mut rec);
        assert_eq!(rec.walks, [m.owner], "case {}", c.index);
        let calls = &c.outputs[0];
        assert_eq!(word(calls, 0), 1, "case {} calls of 0x6974A0", c.index);
        assert_eq!(word(calls, 4), 0, "case {} stub", c.index);
        assert_eq!(word(calls, 8), 0x0069_9AB0, "case {} return address", c.index);
        assert_eq!(word(calls, 16), arg, "case {} update argument", c.index);
        assert_eq!(c.outputs[1], write_back(block, &m), "case {} object block", c.index);
        if was_active {
            kept += 1;
        } else {
            armed += 1;
        }
    }
    assert!(armed > 0 && kept > 0);
}
