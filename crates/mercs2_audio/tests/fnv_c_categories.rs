//! Job `c_categories`: exe functions of the category table, the category slots and the pending-change queue against the exe's own
//! bytes. Each test reads the vectors file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`), builds the port's items from the same input buffers, runs the port's item and compares every captured output.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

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

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Write the little-endian word `w` at `off`.
    pub fn put(b: &mut [u8], off: usize, w: u32) {
        b[off..off + 4].copy_from_slice(&w.to_le_bytes());
    }

    fn is_nan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// Whether `bits` is a signalling NaN of an `f32`.
    pub fn is_snan(bits: u32) -> bool {
        is_nan(bits) && bits & 0x0040_0000 == 0
    }

    /// The signalling-NaN allowance (BRIEF_LANE.md, "Signalling NaNs"): the harness's emulator keeps a signalling NaN's bits through
    /// `fld m32`, a processor quiets it. On a row where a float input is a signalling NaN only, the top mantissa bit of every NaN
    /// float is set on both sides before they are compared; every other row compares bit for bit.
    pub fn quiet_if_snan_row(row_has_snan: bool, bits: u32) -> u32 {
        if row_has_snan && is_nan(bits) {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// The invalid-operation NaN allowance (BRIEF_LANE.md, "The NaN an invalid operation gives"): an x86 processor gives
    /// `0xFFC00000` for an invalid operation, the arm64 machine the tests run on gives `0x7FC00000`. Only that pair is loosened.
    pub fn x86_default_nan(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    /// Whether the exe's float bits and the port's agree under the two allowances above.
    pub fn floats_agree(row_has_snan: bool, exe: u32, port: u32) -> bool {
        quiet_if_snan_row(row_has_snan, exe) == quiet_if_snan_row(row_has_snan, port) || x86_default_nan(exe, port)
    }

    /// One call a recording stub received, decoded from a `calls` capture with the header's `# stub:` lines.
    pub struct Call {
        pub stub: String,
        pub args: Vec<u32>,
    }

    /// The `# stub: <index> <name> at=0x<address> args=<name>:word|<bytes>,...` lines of a vectors file.
    pub fn stub_decls(text: &str) -> Vec<(u32, String, Vec<u32>)> {
        let mut out = Vec::new();
        for line in text.lines().filter_map(|l| l.strip_prefix("# stub: ")) {
            let f: Vec<&str> = line.split(' ').collect();
            let args = f.iter().find_map(|p| p.strip_prefix("args=")).unwrap_or("");
            let bytes = args.split(',').filter(|a| !a.is_empty()).map(|a| match a.split_once(':').expect("name:width").1 {
                "word" => 0,
                n => n.parse().expect("bytes"),
            });
            out.push((f[0].parse().expect("stub index"), f[1].to_string(), bytes.collect()));
        }
        out
    }

    /// Decode a `calls` capture: `u32 count`, then per call `u32 stub index`, `u32 return address`, and per argument of the
    /// stub a `u32 word` and, where the stub declared bytes, that many bytes.
    pub fn decode_calls(decls: &[(u32, String, Vec<u32>)], b: &[u8]) -> Vec<Call> {
        let mut at = 4;
        let mut calls = Vec::new();
        for _ in 0..word(b, 0) {
            let index = word(b, at);
            at += 8;
            let (_, name, args) = decls.iter().find(|d| d.0 == index).expect("a declared stub");
            let mut words = Vec::new();
            for bytes in args {
                words.push(word(b, at));
                at += 4 + *bytes as usize;
            }
            calls.push(Call { stub: name.clone(), args: words });
        }
        assert_eq!(at, b.len(), "the calls capture has bytes after its last call");
        calls
    }
}

use mercs2_audio::categories::{
    CategoryRecord, CategorySlot, CategoryTable, PendingEntry, PendingQueue, SlotCallees, CATEGORY_SLOT_BYTES, CATEGORY_SLOT_COUNT,
    PENDING_BUFFER_CAPACITY,
};
use mercs2_audio::{CueEntry, SoundDb};
use support::{decode_calls, floats_agree, is_snan, load, put, returned, stub_decls, word, Call};

/// What the port's items did through the callees the port lacks.
#[derive(Debug, PartialEq)]
enum Ev {
    FadeVolume { record: usize, value: u32 },
    FadePitch { record: usize, value: u32 },
    Down { record: usize, guid: u32, level: u32, length: u32 },
    Up { record: usize, guid: u32, level: u32, length: u32 },
    SlotLevel { slot: usize, level: u32 },
    Master,
}

/// The recording callees: every call is kept.
struct Recorder {
    events: Vec<Ev>,
}

impl SlotCallees for Recorder {
    fn fade_record_volume(&mut self, record: usize, value: f32) {
        self.events.push(Ev::FadeVolume { record, value: value.to_bits() });
    }
    fn fade_record_pitch(&mut self, record: usize, value: f32) {
        self.events.push(Ev::FadePitch { record, value: value.to_bits() });
    }
    fn fade_down(&mut self, record: usize, guid: u32, level: f32, length: f32) {
        self.events.push(Ev::Down { record, guid, level: level.to_bits(), length: length.to_bits() });
    }
    fn fade_up(&mut self, record: usize, guid: u32, level: f32, length: f32) {
        self.events.push(Ev::Up { record, guid, level: level.to_bits(), length: length.to_bits() });
    }
    fn set_slot_level(&mut self, slot: usize, level: f32) {
        self.events.push(Ev::SlotLevel { slot, level: level.to_bits() });
    }
    fn master_fade(&mut self) {
        self.events.push(Ev::Master);
    }
}

/// The port's category table from the exe's captured buffers: `mach` (`+4` slots, `+8` records, `+0xC` count, `+0x10` database
/// pointer), `recs` (16-byte records), `db` (empty when the pointer was null) and `slots` (empty when the spec has none).
fn build_table(mach: &[u8], recs: &[u8], db: &[u8], slots: &[u8]) -> CategoryTable {
    let base = word(mach, 8);
    let count = word(mach, 0xC) as usize;
    let keys = if word(mach, 0x10) == 0 || db.is_empty() {
        None
    } else {
        let n = usize::from(u16::from_le_bytes([db[0xA], db[0xB]]));
        let off = word(db, 0x14) as usize;
        Some((0..n).map(|i| word(db, off + 8 * i)).collect())
    };
    let records = (0..count.min(recs.len() / 16))
        .map(|i| {
            let r = &recs[16 * i..16 * i + 16];
            let parent = word(r, 0);
            CategoryRecord {
                parent: (parent != 0).then(|| (parent.wrapping_sub(base) / 16) as usize),
                volume: f32::from_bits(word(r, 4)),
                pitch: f32::from_bits(word(r, 8)),
                word3: word(r, 12),
            }
        })
        .collect();
    let mut padded = slots.to_vec();
    if !slots.is_empty() {
        padded.resize(4 + CATEGORY_SLOT_BYTES * CATEGORY_SLOT_COUNT, 0);
    }
    let slots = if padded.is_empty() { 0 } else { CATEGORY_SLOT_COUNT };
    let slots = (0..slots)
        .map(|k| {
            let at = 4 + CATEGORY_SLOT_BYTES * k;
            let mut words = [0u32; CATEGORY_SLOT_BYTES / 4];
            for (w, slot_word) in words.iter_mut().enumerate() {
                *slot_word = word(&padded, at + 4 * w);
            }
            CategorySlot { words }
        })
        .collect();
    CategoryTable { db: keys, records, record_base: base, slots }
}

/// The records buffer after the port's work: the input bytes with each record's volume (`+4`) and pitch (`+8`) from the table.
fn records_bytes(table: &CategoryTable, original: &[u8]) -> Vec<u8> {
    let mut out = original.to_vec();
    for (i, r) in table.records.iter().enumerate() {
        put(&mut out, 16 * i + 4, r.volume.to_bits());
        put(&mut out, 16 * i + 8, r.pitch.to_bits());
    }
    out
}

/// Whether any volume (`+4`) or pitch (`+8`) word of the first `count` records is a signalling NaN.
fn recs_have_snan(recs: &[u8], count: usize) -> bool {
    (0..count.min(recs.len() / 16)).any(|i| is_snan(word(recs, 16 * i + 4)) || is_snan(word(recs, 16 * i + 8)))
}

/// Check the exe's call list against the port's events. `map` turns one exe call into the event the port should have made;
/// `None` marks a stub that is not a category callee (the resume stub of a spec).
fn check_calls(case: u32, calls: &[Call], events: &[Ev], row_has_snan: bool, map: &dyn Fn(&Call) -> Option<Ev>) {
    let exe: Vec<Ev> = calls.iter().filter_map(map).collect();
    assert_eq!(exe.len(), events.len(), "case {case}: {} calls in the exe, {} in the port ({events:?})", exe.len(), events.len());
    for (e, p) in exe.iter().zip(events) {
        let same = match (e, p) {
            (Ev::FadeVolume { record: a, value: x }, Ev::FadeVolume { record: b, value: y }) | (Ev::FadePitch { record: a, value: x }, Ev::FadePitch { record: b, value: y }) => {
                a == b && floats_agree(row_has_snan, *x, *y)
            }
            (Ev::Down { record: a, guid: g, level: l, length: n }, Ev::Down { record: b, guid: h, level: m, length: o })
            | (Ev::Up { record: a, guid: g, level: l, length: n }, Ev::Up { record: b, guid: h, level: m, length: o }) => {
                a == b && g == h && floats_agree(row_has_snan, *l, *m) && floats_agree(row_has_snan, *n, *o)
            }
            (Ev::SlotLevel { slot: a, level: x }, Ev::SlotLevel { slot: b, level: y }) => a == b && floats_agree(row_has_snan, *x, *y),
            (Ev::Master, Ev::Master) => true,
            _ => false,
        };
        assert!(same, "case {case}: exe {e:?}, port {p:?}");
    }
}

/// The record a call's `record` register word names, as an index into the table the exe held at `record_base`.
fn record_index(word: u32, base: u32) -> usize {
    (word.wrapping_sub(base) / 16) as usize
}

/// `0x606940` and `0x606990`: the record's volume or pitch times its ancestors', 0.0 or 1.0 when the guid names no record.
fn getter_test(text: &str, function: &str, pitch: bool) {
    let v = load(text, function);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut absent, mut root, mut chained) = (0, 0, 0);
    for c in ok {
        let table = build_table(&c.inputs[2], &c.inputs[3], &c.inputs[4], &[]);
        let guid = c.input_u32(0);
        let got = if pitch { table.pitch_of(guid) } else { table.volume_of(guid) };
        let snan = recs_have_snan(&c.inputs[3], table.records.len());
        let exe = c.output_u32(0);
        assert!(floats_agree(snan, exe, got.to_bits()), "case {} exe {exe:#010X} port {:#010X}", c.index, got.to_bits());
        assert_eq!(c.outputs[1], c.inputs[2], "case {}: the machine is unchanged", c.index);
        assert_eq!(c.outputs[2], c.inputs[3], "case {}: the records are unchanged", c.index);
        match table.find_record(guid) {
            None => absent += 1,
            Some(i) if table.records[i].parent.is_none() => root += 1,
            Some(_) => chained += 1,
        }
    }
    assert!(absent > 0 && root > 0 && chained > 0, "{absent} absent, {root} root, {chained} with ancestors");
}

/// `0x606940` (`categories.rs`, [`CategoryTable::volume_of`]): the category volume getter.
#[test]
fn fn_00606940_category_volume() {
    getter_test(include_str!("fn_vectors/00606940.vec"), "0x00606940", false);
}

/// `0x606990` (`categories.rs`, [`CategoryTable::pitch_of`]): the category pitch getter.
#[test]
fn fn_00606990_category_pitch() {
    getter_test(include_str!("fn_vectors/00606990.vec"), "0x00606990", true);
}

/// `0x6069F0` and `0x606A30`: hand the record and the length to the fade start of the volume or the pitch.
fn start_fade_test(text: &str, function: &str, pitch: bool) {
    let v = load(text, function);
    let decls = stub_decls(text);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut absent, mut called) = (0, 0);
    for c in ok {
        let table = build_table(&c.inputs[3], &c.inputs[5], &c.inputs[6], &[]);
        let mut rec = Recorder { events: Vec::new() };
        let length = c.input_f32(1);
        if pitch {
            table.start_pitch_fade(c.input_u32(0), length, &mut rec);
        } else {
            table.start_volume_fade(c.input_u32(0), length, &mut rec);
        }
        let calls = decode_calls(&decls, &c.outputs[1]);
        let base = table.record_base;
        let slots = word(&c.inputs[3], 4);
        check_calls(c.index, &calls, &rec.events, is_snan(length.to_bits()), &|call| {
            assert_eq!(call.args[1], slots, "case {}: edx is the slots object", c.index);
            let (record, value) = (record_index(call.args[2], base), call.args[0]);
            Some(if pitch { Ev::FadePitch { record, value } } else { Ev::FadeVolume { record, value } })
        });
        assert_eq!(c.outputs[0], c.inputs[3], "case {}: the machine is unchanged", c.index);
        if calls.is_empty() {
            absent += 1;
        } else {
            called += 1;
        }
    }
    assert!(absent > 0 && called > 0, "{absent} without a record, {called} with");
}

/// `0x6069F0` (`categories.rs`, [`CategoryTable::start_volume_fade`]).
#[test]
fn fn_006069f0_start_volume_fade() {
    start_fade_test(include_str!("fn_vectors/006069f0.vec"), "0x006069f0", false);
}

/// `0x606A30` (`categories.rs`, [`CategoryTable::start_pitch_fade`]).
#[test]
fn fn_00606a30_start_pitch_fade() {
    start_fade_test(include_str!("fn_vectors/00606a30.vec"), "0x00606a30", true);
}

/// `0x82E650` (`categories.rs`, [`CategorySlot::init`]): the slot initialiser; the four bytes after the 0x2C-byte slot are untouched.
#[test]
fn fn_0082e650_slot_init() {
    let v = load(include_str!("fn_vectors/0082e650.vec"), "0x0082e650");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    for c in ok {
        let input = &c.inputs[0];
        let mut words = [0u32; CATEGORY_SLOT_BYTES / 4];
        for (w, slot_word) in words.iter_mut().enumerate() {
            *slot_word = word(input, 4 * w);
        }
        let mut slot = CategorySlot { words };
        slot.init();
        let mut expected = input.clone();
        for (w, slot_word) in slot.words.iter().enumerate() {
            put(&mut expected, 4 * w, *slot_word);
        }
        assert_eq!(c.outputs[1], expected, "case {}", c.index);
    }
}

/// `0x82F770`: the stub of `0x835DA0` answers `remove`; the port's catalog holds one table that [`SoundDb::remove_table`] removes
/// exactly when `remove` is set. The port resets the slots exactly when the exe does.
fn reset_slots_test(text: &str, remove: bool) {
    const TABLE: u32 = 0x1234;
    let v = load(text, "0x0082f770");
    let decls = stub_decls(text);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut reset, mut kept) = (0, 0);
    for c in ok {
        let mut table = build_table(&c.inputs[0], &[], &[], &c.inputs[1]);
        table.records = vec![CategoryRecord { parent: None, volume: 0.0, pitch: 0.0, word3: 0 }; word(&c.inputs[0], 0xC) as usize];
        let mut catalog = SoundDb::from_cues(0x1D, vec![CueEntry::routed(7, TABLE, 0)]);
        table.reset_slots(&mut catalog, if remove { TABLE } else { TABLE + 1 });
        assert_eq!(catalog.find_cue(7).is_none(), remove, "case {}: the table is removed exactly when the exe's callee answered AL = 1", c.index);
        let calls = decode_calls(&decls, &c.outputs[2]);
        assert_eq!(calls.len(), 1, "case {}: one call of 0x835DA0", c.index);
        assert_eq!(calls[0].stub, "remove");
        assert_ne!(calls[0].args[0], 0, "case {}: the argument is the address of the machine's +8 field", c.index);
        let mut expected = c.inputs[1].clone();
        for (k, slot) in table.slots.iter().enumerate() {
            for (w, slot_word) in slot.words.iter().enumerate() {
                put(&mut expected, 4 + CATEGORY_SLOT_BYTES * k + 4 * w, *slot_word);
            }
        }
        assert_eq!(c.outputs[1], expected, "case {}: the slots", c.index);
        assert_eq!(c.outputs[0], c.inputs[0], "case {}: the machine is unchanged", c.index);
        if c.inputs[1] == expected {
            kept += 1;
        } else {
            reset += 1;
        }
    }
    if remove {
        assert!(reset > 0 && kept > 0, "{reset} reset, {kept} kept");
    } else {
        assert_eq!((reset, kept > 0), (0, true));
    }
}

/// `0x82F770` (`categories.rs`, [`CategoryTable::reset_slots`]): `0x835DA0` removes a table (`AL` = 1).
#[test]
fn fn_0082f770_reset_slots_table_removed() {
    reset_slots_test(include_str!("fn_vectors/0082f770.vec"), true);
}

/// `0x82F770` ([`CategoryTable::reset_slots`]): `0x835DA0` removes nothing (`AL` = 0); the slots are left alone.
#[test]
fn fn_0082f770_reset_slots_nothing_removed() {
    reset_slots_test(include_str!("fn_vectors/0082f770_al0.vec"), false);
}

/// `0x82F280` (`categories.rs`, [`CategoryTable::set_volume`]): clamp the level; a record linked from one of the first sixteen
/// slots hands the level to `0x8303C0`, any other record takes it as its volume.
#[test]
fn fn_0082f280_set_volume() {
    let text = include_str!("fn_vectors/0082f280.vec");
    let v = load(text, "0x0082f280");
    let decls = stub_decls(text);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut absent, mut stored, mut linked) = (0, 0, 0);
    let mut hit_slots = std::collections::BTreeSet::new();
    for c in ok {
        let mut table = build_table(&c.inputs[0], &c.inputs[4], &c.inputs[5], &c.inputs[3]);
        let mut rec = Recorder { events: Vec::new() };
        let (guid, level) = (c.input_u32(1), c.input_f32(2));
        table.set_volume(guid, level, &mut rec);
        let calls = decode_calls(&decls, &c.outputs[2]);
        let slots = word(&c.inputs[0], 4);
        let xmm0 = c.output_u32(3);
        check_calls(c.index, &calls, &rec.events, false, &|call| {
            assert_eq!(call.stub, "slotlevel");
            Some(Ev::SlotLevel { slot: (call.args[0].wrapping_sub(slots).wrapping_sub(4) / CATEGORY_SLOT_BYTES as u32) as usize, level: xmm0 })
        });
        assert_eq!(c.outputs[1], records_bytes(&table, &c.inputs[4]), "case {}: the records", c.index);
        assert_eq!(c.outputs[0], c.inputs[0], "case {}: the machine is unchanged", c.index);
        match (table.find_record(guid), calls.len()) {
            (None, _) => absent += 1,
            (Some(_), 0) => stored += 1,
            (Some(_), _) => linked += 1,
        }
        if let Some(Ev::SlotLevel { slot, .. }) = rec.events.first() {
            hit_slots.insert(*slot);
        }
    }
    assert!(absent > 0 && stored > 0 && linked > 0, "{absent} absent, {stored} stored, {linked} linked");
    assert_eq!(hit_slots, std::collections::BTreeSet::from([0, 1, 15]), "the slots the tail call was made for (records 1, 3 and 2), slot 15 being the last one searched");
}

/// `0x82F310` and `0x82F380`: clamp the level, then hand the record, guid, level and length to the fade start.
fn category_fade_test(text: &str, function: &str, up: bool) {
    let v = load(text, function);
    let decls = stub_decls(text);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut absent, mut called, mut clamped) = (0, 0, 0);
    for c in ok {
        let table = build_table(&c.inputs[0], &c.inputs[5], &c.inputs[6], &[]);
        let mut rec = Recorder { events: Vec::new() };
        let (guid, level, length) = (c.input_u32(1), c.input_f32(2), c.input_f32(3));
        if up {
            table.category_fade_up(guid, level, length, &mut rec);
        } else {
            table.category_fade_down(guid, level, length, &mut rec);
        }
        let calls = decode_calls(&decls, &c.outputs[1]);
        let (base, slots) = (table.record_base, word(&c.inputs[0], 4));
        let snan = is_snan(level.to_bits()) || is_snan(length.to_bits());
        check_calls(c.index, &calls, &rec.events, snan, &|call| {
            assert_eq!(call.args[4], slots, "case {}: edi is the slots object", c.index);
            let (record, guid, level, length) = (record_index(call.args[3], base), call.args[0], call.args[1], call.args[2]);
            Some(if up { Ev::Up { record, guid, level, length } } else { Ev::Down { record, guid, level, length } })
        });
        assert_eq!(c.outputs[0], c.inputs[0], "case {}: the machine is unchanged", c.index);
        if calls.is_empty() {
            absent += 1;
        } else {
            called += 1;
            if level < 0.0 || level > 1.0 {
                clamped += 1;
            }
        }
    }
    assert!(absent > 0 && called > 0 && clamped > 0, "{absent} without a record, {called} with, {clamped} clamped");
}

/// `0x82F310` (`categories.rs`, [`CategoryTable::category_fade_down`]).
#[test]
fn fn_0082f310_category_fade_down() {
    category_fade_test(include_str!("fn_vectors/0082f310.vec"), "0x0082f310", false);
}

/// `0x82F380` (`categories.rs`, [`CategoryTable::category_fade_up`]).
#[test]
fn fn_0082f380_category_fade_up() {
    category_fade_test(include_str!("fn_vectors/0082f380.vec"), "0x0082f380", true);
}

/// `0x607960` (`categories.rs`, [`PendingQueue::enqueue`]): append one entry to the buffer other than the drained one; a full
/// buffer drops it.
#[test]
fn fn_00607960_enqueue() {
    let v = load(include_str!("fn_vectors/00607960.vec"), "0x00607960");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut appended, mut dropped) = (0, 0);
    for c in ok {
        let owner = &c.inputs[0];
        let entry_at = |buf: &[u8], i: usize| PendingEntry {
            kind: word(buf, 16 * i),
            guid: word(buf, 16 * i + 4),
            value: f32::from_bits(word(buf, 16 * i + 8)),
            length: f32::from_bits(word(buf, 16 * i + 12)),
        };
        let load_buf = |buf: &[u8]| -> [PendingEntry; PENDING_BUFFER_CAPACITY] { std::array::from_fn(|i| entry_at(buf, i)) };
        let mut queue = PendingQueue {
            index: word(owner, 0x144),
            counts: [word(owner, 0x13C) as i32, word(owner, 0x140) as i32],
            buffers: [load_buf(&c.inputs[5]), load_buf(&c.inputs[6])],
        };
        let before = queue.counts;
        queue.enqueue(c.input_u32(2), c.input_u32(3), c.input_f32(1), c.input_f32(4));
        let mut expected_owner = owner.clone();
        put(&mut expected_owner, 0x13C, queue.counts[0] as u32);
        put(&mut expected_owner, 0x140, queue.counts[1] as u32);
        let mut expected = [c.inputs[5].clone(), c.inputs[6].clone()];
        for (b, buf) in expected.iter_mut().enumerate() {
            for (i, e) in queue.buffers[b].iter().enumerate() {
                put(buf, 16 * i, e.kind);
                put(buf, 16 * i + 4, e.guid);
                put(buf, 16 * i + 8, e.value.to_bits());
                put(buf, 16 * i + 12, e.length.to_bits());
            }
        }
        assert_eq!(c.outputs[0], expected_owner, "case {}: the owner", c.index);
        assert_eq!(c.outputs[1], expected[0], "case {}: the first buffer", c.index);
        assert_eq!(c.outputs[2], expected[1], "case {}: the second buffer", c.index);
        if queue.counts == before {
            dropped += 1;
        } else {
            appended += 1;
        }
    }
    assert!(appended > 0 && dropped > 0, "{appended} appended, {dropped} dropped");
}

/// `0x6079F0` (the per-entry block of `0x6079C0`; `categories.rs`, [`CategoryTable::apply_pending`]): the entry's kind picks the call.
#[test]
fn fn_006079f0_apply_pending() {
    let text = include_str!("fn_vectors/006079f0.vec");
    let v = load(text, "0x006079f0");
    let decls = stub_decls(text);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let mut kinds = [0usize; 9];
    for c in ok {
        let mut table = build_table(&c.inputs[5], &c.inputs[8], &c.inputs[9], &c.inputs[7]);
        let buf = &c.inputs[10 + (c.input_u32(0) & 1) as usize];
        let off = c.input_u32(1) as usize;
        let entry = PendingEntry {
            kind: word(buf, off),
            guid: word(buf, off + 4),
            value: f32::from_bits(word(buf, off + 8)),
            length: f32::from_bits(word(buf, off + 12)),
        };
        let mut rec = Recorder { events: Vec::new() };
        table.apply_pending(&entry, &mut rec);
        let calls = decode_calls(&decls, &c.outputs[2]);
        let (base, slots) = (table.record_base, word(&c.inputs[5], 4));
        let xmm0 = c.output_u32(3);
        let snan = is_snan(entry.value.to_bits()) || is_snan(entry.length.to_bits());
        check_calls(c.index, &calls, &rec.events, snan, &|call| match call.stub.as_str() {
            "resume" => None,
            "master" => Some(Ev::Master),
            "slotlevel" => Some(Ev::SlotLevel { slot: (call.args[0].wrapping_sub(slots).wrapping_sub(4) / CATEGORY_SLOT_BYTES as u32) as usize, level: xmm0 }),
            "fadevol" => Some(Ev::FadeVolume { record: record_index(call.args[2], base), value: call.args[0] }),
            "fadepitch" => Some(Ev::FadePitch { record: record_index(call.args[2], base), value: call.args[0] }),
            "down" => Some(Ev::Down { record: record_index(call.args[3], base), guid: call.args[0], level: call.args[1], length: call.args[2] }),
            "up" => Some(Ev::Up { record: record_index(call.args[3], base), guid: call.args[0], level: call.args[1], length: call.args[2] }),
            other => panic!("case {}: stub {other}", c.index),
        });
        assert_eq!(c.outputs[1], records_bytes(&table, &c.inputs[8]), "case {}: the records", c.index);
        assert_eq!(c.outputs[0], c.inputs[5], "case {}: the machine is unchanged", c.index);
        kinds[entry.kind.min(8) as usize] += 1;
    }
    assert!(kinds.iter().all(|&n| n > 0), "every kind 0..7 and the kinds above 7 are reached: {kinds:?}");
}
