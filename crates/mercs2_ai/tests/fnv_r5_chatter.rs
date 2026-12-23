//! The chatter manager's functions of `post.rs` against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item, and compares what the exe captured bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and the image above, and that every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let stopped: Vec<u32> = v.cases.iter().filter(|c| c.end != End::Returned).map(|c| c.index).collect();
        assert!(stopped.is_empty(), "rows that did not return: {stopped:?}");
        v
    }

    /// Whether the exe's float word and the port's agree: bit for bit, except that the NaN of an invalid operation is
    /// `0xFFC00000` on x86, which is what the exe gives, and `0x7FC00000` on the arm64 machine the tests run on.
    pub fn same_f32(exe: u32, port: f32) -> bool {
        exe == port.to_bits() || (exe == 0xFFC0_0000 && port.to_bits() == 0x7FC0_0000)
    }

    /// The little-endian word at `off` of a buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The half word at `off` of a buffer.
    pub fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    /// Writes a word at `off`.
    pub fn put(b: &mut [u8], off: usize, w: u32) {
        b[off..off + 4].copy_from_slice(&w.to_le_bytes());
    }

    /// Writes a half word at `off`.
    pub fn put16(b: &mut [u8], off: usize, w: u16) {
        b[off..off + 2].copy_from_slice(&w.to_le_bytes());
    }

    /// The f32 the case's argument `i` holds at `off`.
    pub fn f(c: &Case, i: usize, off: usize) -> f32 {
        f32::from_bits(word(&c.inputs[i], off))
    }
}

use mercs2_ai::post::{
    condition_4f18b0, priority_walk, row_weight, rows_for, urgent_walk, Chatter, ChatterAsset, ChatterEngine,
    ChatterLine, ChatterRow, ConditionWorld, CooldownRows, Cooldowns, Cue, Durations, LineOut, LineText, Message,
    RemarkContext, Saying, Words, CHATTER_TYPE, COOLDOWN_ROWS, COOLDOWN_SLOTS, DURATION_SLOTS, PLAYED_HERE, PLAYING_LINES,
};
use mercs2_formats::fn_vectors::Vectors;
use std::cell::RefCell;
use support::{f, half, load, put, put16, same_f32, word};

/// The callee stubs of `004f18b0.yaml` as the port's [`ConditionWorld`]: the same answers from the same block `v`, and
/// the same records, sixteen bytes a callee.
struct Stubs<'a> {
    v: &'a [u8],
    speaker: u32,
    seen: RefCell<[u32; 44]>,
}

impl Stubs<'_> {
    /// Counts a call of the callee whose record starts at `+16 * k` and records its words.
    fn record(&self, k: usize, words: &[u32]) {
        let mut seen = self.seen.borrow_mut();
        seen[4 * k] += 1;
        for (i, &w) in words.iter().enumerate() {
            seen[4 * k + 1 + i] = w;
        }
    }

    fn v(&self, off: usize) -> u32 {
        word(self.v, off)
    }

    fn table(&self, table: u32, key: u32) -> bool {
        self.record(9, &[table, key]);
        table == self.v(0x2C) || table == self.v(0x30)
    }
}

impl ConditionWorld for Stubs<'_> {
    fn has_label(&self, guid: u32, label: u32) -> bool {
        self.record(0, &[guid, label]);
        label == self.v(0x00)
    }
    fn soldier_4f1ed0(&self, guid: u32) -> bool {
        self.record(1, &[guid]);
        self.v(0x04) as u8 != 0
    }
    fn vehicle_class_4f20d0(&self, guid: u32) -> u32 {
        self.record(2, &[guid]);
        self.v(0x08)
    }
    fn soldier_4f1fa0(&self, guid: u32) -> bool {
        self.record(3, &[guid]);
        self.v(0x0C) as u8 != 0
    }
    fn heavy_4f2090(&self, guid: u32) -> bool {
        self.record(4, &[guid]);
        self.v(0x10) as u8 != 0
    }
    fn listed_4e1270(&self, guid: u32) -> Option<bool> {
        self.record(5, &[guid]);
        Some(self.v(0x14) as u8 != 0)
    }
    fn faction_588350(&self, guid: u32) -> u32 {
        self.record(6, &[guid]);
        // The stub answers by whether eax is the speaker (`cmp eax,ebx`).
        self.v(if guid == self.speaker { 0x18 } else { 0x1C })
    }
    fn relation_5880d0(&self, from: u32, to: u32) -> f32 {
        self.record(7, &[from, to]);
        f32::from_bits(self.v(0x20))
    }
    fn attitude_588730(&self, speaker: u32, subject: u32) -> Option<f32> {
        self.record(8, &[speaker, subject]);
        Some(f32::from_bits(self.v(0x24)))
    }
    fn row_17bcc78(&self, guid: u32) -> Option<Option<u32>> {
        Some(self.table(0x017B_CC78, guid).then_some(self.v(0x34)))
    }
    fn has_row_17bcae8(&self, key: u32) -> Option<bool> {
        Some(self.table(0x017B_CAE8, key))
    }
    fn has_row_17bcb88(&self, guid: u32) -> bool {
        self.table(0x017B_CB88, guid)
    }
    fn has_row_17be168(&self, guid: u32) -> bool {
        self.table(0x017B_E168, guid)
    }
    fn score_4efac0(&self, guid: u32, label: u32) -> f32 {
        self.record(10, &[guid, label]);
        f32::from_bits(self.v(0x28))
    }
    fn object_value_60(&self, _guid: u32) -> Option<f32> {
        None
    }
    fn row_17bc778(&self, _guid: u32) -> Option<u32> {
        None
    }
    fn template_of_6654b0(&self, key: u32) -> u32 {
        key
    }
    fn template_named_672f60(&self, name: u32) -> u32 {
        name
    }
}

/// `0x4F18B0`: xmm0, and each callee's number of calls and the words of its last one.
#[test]
fn fn_004f18b0_judge_a_subject_by_name() {
    let v = load(include_str!("fn_vectors/004f18b0.vec"), "0x004f18b0");
    assert!(v.cases.len() >= 100, "{}", v.cases.len());
    let mut answers = std::collections::BTreeSet::new();
    for c in &v.cases {
        let input = |i: usize| word(&c.inputs[i], 0);
        let stubs = Stubs { v: &c.inputs[5], speaker: input(2), seen: RefCell::new([0; 44]) };
        let got = condition_4f18b0(input(0), input(1), input(2), input(3), &stubs).expect("every question is answered");
        assert_eq!(c.output_u32(0), got.to_bits(), "case {} condition {:08x}", c.index, input(0));
        let seen = stubs.seen.borrow();
        for k in 0..11 {
            let exe: Vec<u32> = (0..4).map(|i| word(&c.outputs[1], 16 * k + 4 * i)).collect();
            assert_eq!(exe, &seen[4 * k..4 * k + 4], "case {} condition {:08x} callee {k}", c.index, input(0));
        }
        answers.insert(got.to_bits());
    }
    assert!(answers.len() >= 4, "{answers:x?}");
}

/// The three judging callees of `0045d130.yaml`: each call logged (id and words) and answered from the block `v`.
struct Judges<'a> {
    v: &'a [u8],
    log: RefCell<Vec<[u32; 5]>>,
}

impl ConditionWorld for Judges<'_> {
    fn weight_4f1790(&self, a: u32, b: u32) -> f32 {
        self.log.borrow_mut().push([1, a, b, 0, 0]);
        f32::from_bits(word(self.v, 0))
    }
    fn has_label(&self, guid: u32, label: u32) -> bool {
        self.log.borrow_mut().push([2, guid, label, 0, 0]);
        self.v[4] != 0
    }
    fn judge_4f18b0(&self, condition: u32, subject: u32, speaker: u32, position: u32) -> Option<f32> {
        self.log.borrow_mut().push([3, condition, subject, speaker, position]);
        Some(f32::from_bits(word(self.v, 8)))
    }
    fn vehicle_class_4f20d0(&self, _guid: u32) -> u32 {
        unreachable!("the judging callees are replaced")
    }
    fn object_value_60(&self, _guid: u32) -> Option<f32> {
        None
    }
    fn listed_4e1270(&self, _guid: u32) -> Option<bool> {
        unreachable!("the judging callees are replaced")
    }
    fn faction_588350(&self, _guid: u32) -> u32 {
        0
    }
    fn relation_5880d0(&self, _from: u32, _to: u32) -> f32 {
        0.0
    }
    fn attitude_588730(&self, _speaker: u32, _subject: u32) -> Option<f32> {
        unreachable!("the judging callees are replaced")
    }
    fn row_17bcc78(&self, _guid: u32) -> Option<Option<u32>> {
        unreachable!("the judging callees are replaced")
    }
    fn has_row_17bcae8(&self, _key: u32) -> Option<bool> {
        unreachable!("the judging callees are replaced")
    }
    fn has_row_17bcb88(&self, _guid: u32) -> bool {
        false
    }
    fn has_row_17be168(&self, _guid: u32) -> bool {
        false
    }
    fn row_17bc778(&self, _guid: u32) -> Option<u32> {
        None
    }
    fn template_of_6654b0(&self, key: u32) -> u32 {
        key
    }
    fn template_named_672f60(&self, name: u32) -> u32 {
        name
    }
}

/// The row of a case: six condition bytes and the kind at `+8`.
fn row_of(b: &[u8]) -> ChatterRow {
    ChatterRow { conditions: std::array::from_fn(|i| b[i]), kind: word(b, 8), lines: Vec::new() }
}

/// The context of a case: five words.
fn context_of(b: &[u8]) -> RemarkContext {
    RemarkContext { speaker: word(b, 0), kind: word(b, 4), a08: word(b, 8), a0c: word(b, 12), a10: word(b, 16) }
}

/// `0x45D130`: xmm0 and the judging calls in order.
#[test]
fn fn_0045d130_weigh_a_row() {
    let v = load(include_str!("fn_vectors/0045d130.vec"), "0x0045d130");
    assert!(v.cases.len() > 400, "{}", v.cases.len());
    let mut weights = std::collections::BTreeSet::new();
    for c in &v.cases {
        let judges = Judges { v: &c.inputs[1], log: RefCell::new(Vec::new()) };
        let got = row_weight(&row_of(&c.inputs[4]), &context_of(&c.inputs[3]), c.inputs[2][0] != 0, &judges);
        assert!(same_f32(c.output_u32(0), got), "case {}: {:08x} {got}", c.index, c.output_u32(0));
        let log = judges.log.borrow();
        let exe = &c.outputs[1];
        assert_eq!(word(exe, 0) as usize, log.len(), "case {}: calls {log:x?}", c.index);
        for (k, call) in log.iter().enumerate() {
            let words: [u32; 5] = std::array::from_fn(|i| word(exe, 4 + 32 * k + 4 * i));
            assert_eq!(&words, call, "case {} call {k}", c.index);
        }
        weights.insert(got.to_bits());
    }
    assert!(weights.len() >= 7, "{weights:x?}");
}

/// `0x45D3F0`: al, the row's 0x14 bytes and the lines behind their count, over rows of the shipped layout.
#[test]
fn fn_0045d3f0_read_a_row() {
    let v = load(include_str!("fn_vectors/0045d3f0.vec"), "0x0045d3f0");
    assert_eq!(v.cases.len(), 13);
    let mut lines = 0;
    for c in &v.cases {
        let pos = word(&c.inputs[0], 0x10) as usize;
        let (data, version) = (&c.inputs[1], word(&c.inputs[3], 0));
        let mut words = Words(&data[pos..]);
        // The spec's stand-in for 0x4F01E0 answers the name's low byte.
        let row = ChatterRow::read(&mut words, version, &mut |m| m as u8).expect("the data holds the row");
        assert_eq!(c.output_u32(0) & 0xFF, u32::from(!row.lines.is_empty()), "case {}", c.index);

        let mut exe_row = [0xCDu8; 0x14];
        exe_row[..6].copy_from_slice(&row.conditions);
        put(&mut exe_row, 8, row.kind);
        put(&mut exe_row, 0xC, row.lines.len() as u32);
        put(&mut exe_row, 0x10, if row.lines.is_empty() { 0 } else { 0x014D_1004 });
        assert_eq!(c.outputs[1], exe_row, "case {} row", c.index);

        let mut held = vec![0u8; 0x40];
        if !row.lines.is_empty() {
            assert!(row.lines.len() <= 4, "case {}: {} lines", c.index, row.lines.len());
            put(&mut held, 0, row.lines.len() as u32);
            for (i, line) in row.lines.iter().enumerate() {
                let at = 4 + 12 * i;
                put(&mut held, at, line.sound);
                put16(&mut held, at + 4, line.at_4 as u16);
                put16(&mut held, at + 6, line.weight as u16);
                held[at + 8..at + 11].copy_from_slice(&line.missions);
                held[at + 11] = line.flags;
            }
        }
        assert_eq!(c.outputs[2], held, "case {} lines", c.index);
        lines += row.lines.len();
    }
    assert!(lines > 15, "{lines}");
}

/// `0x4F01E0`: al and the missions' index, count and states.
#[test]
fn fn_004f01e0_index_of_a_mission() {
    let v = load(include_str!("fn_vectors/004f01e0.vec"), "0x004f01e0");
    assert!(v.cases.len() >= 35, "{}", v.cases.len());
    let mut answers = std::collections::BTreeSet::new();
    for c in &v.cases {
        let m = &c.inputs[2];
        let mut chatter = Chatter {
            at_ef7c: word(m, 0),
            mission_rows: m[5..0x85].to_vec(),
            mission_keys: m[0x88..0x288].to_vec(),
            mission_states: m[0x288..0x2C8].iter().map(|&b| b as i8).collect(),
            at_f244: m[0x2C8],
            ..Chatter::default()
        };
        let got = chatter.mission_index(word(&c.inputs[1], 0));
        assert_eq!(c.output_u32(0) as u8, got, "case {}", c.index);
        let mut held = m.clone();
        put(&mut held, 0, chatter.at_ef7c);
        held[5..0x85].copy_from_slice(&chatter.mission_rows);
        held[0x88..0x288].copy_from_slice(&chatter.mission_keys);
        for (b, &s) in held[0x288..0x2C8].iter_mut().zip(&chatter.mission_states) {
            *b = s as u8;
        }
        held[0x2C8] = chatter.at_f244;
        assert_eq!(c.outputs[1], held, "case {}", c.index);
        answers.insert(got);
    }
    assert!(answers.contains(&0xFF) && answers.len() > 4, "{answers:x?}");
}

/// A manager whose first missions have the states of `b`.
fn with_states(b: &[u8]) -> Chatter {
    let mut chatter = Chatter::default();
    for (held, &s) in chatter.mission_states.iter_mut().zip(b) {
        *held = s as i8;
    }
    chatter
}

/// `0x4F0260`: al. The exe answers 1 for a NULL pointer, which the port's array cannot be.
#[test]
fn fn_004f0260_missions_of_a_line() {
    let v = load(include_str!("fn_vectors/004f0260.vec"), "0x004f0260");
    assert!(v.cases.len() > 200, "{}", v.cases.len());
    let (mut allowed, mut refused) = (0, 0);
    for c in &v.cases {
        let bytes = &c.inputs[0];
        if bytes.is_empty() {
            assert_eq!(c.output_u32(0) as u8, 1, "case {}", c.index);
            continue;
        }
        let got = with_states(&c.inputs[2]).missions_allow([bytes[0], bytes[1], bytes[2]]);
        assert_eq!(c.output_u32(0) as u8, u8::from(got), "case {}: {bytes:x?}", c.index);
        if got {
            allowed += 1;
        } else {
            refused += 1;
        }
    }
    assert!(allowed > 30 && refused > 30, "allowed {allowed} refused {refused}");
}

/// Where `0045cea0.yaml` has its rows.
const ROWS_AT: u32 = 0x014D_1100;

/// `0x45CEA0`: eax and the row pointers written.
#[test]
fn fn_0045cea0_rows_of_a_remark() {
    let v = load(include_str!("fn_vectors/0045cea0.vec"), "0x0045cea0");
    assert!(v.cases.len() >= 25, "{}", v.cases.len());
    let mut numbers = std::collections::BTreeSet::new();
    for c in &v.cases {
        let (asset, rows) = (&c.inputs[2], &c.inputs[5]);
        let count = word(asset, 0x18) as usize;
        assert!(count <= 4, "case {}: {count} rows", c.index);
        let asset = ChatterAsset { rows: (0..count).map(|i| row_of(&rows[20 * i..20 * i + 20])).collect() };
        let judges = Judges { v: &c.inputs[3], log: RefCell::new(Vec::new()) };
        let got = rows_for(&asset, &context_of(&c.inputs[0]), c.inputs[4][0] != 0, &judges);
        assert_eq!(c.output_u32(0) as usize, got.len(), "case {}", c.index);
        let mut held = vec![0xCDu8; 16];
        for (k, &i) in got.iter().enumerate() {
            put(&mut held, 4 * k, ROWS_AT + 20 * i as u32);
        }
        assert_eq!(c.outputs[1], held, "case {}", c.index);
        numbers.insert(got.len());
    }
    assert!(numbers.len() >= 4, "{numbers:?}");
}

/// Where `0045cef0.yaml` has its lines.
const LINES_AT: u32 = 0x014D_1000;

/// `0x45CEF0`: the line drawn and the generator after it.
#[test]
fn fn_0045cef0_draw_a_line() {
    let v = load(include_str!("fn_vectors/0045cef0.vec"), "0x0045cef0");
    assert!(v.cases.len() >= 80, "{}", v.cases.len());
    let (mut none, mut drawn) = (0, std::collections::BTreeSet::new());
    for c in &v.cases {
        let count = (word(&c.inputs[0], 0x0C) as i32).max(0) as usize;
        assert!(count <= 131, "case {}: {count} lines", c.index);
        let (lines, mask) = (&c.inputs[3], word(&c.inputs[2], 0));
        let line = |i: usize| {
            let at = 12 * i;
            ChatterLine {
                sound: word(lines, at),
                at_4: half(lines, at + 4) as i16,
                weight: half(lines, at + 6) as i16,
                missions: [lines[at + 8], lines[at + 9], lines[at + 10]],
                flags: lines[at + 11],
            }
        };
        let row = ChatterRow { lines: (0..count).map(line).collect(), ..ChatterRow::default() };
        let mut chatter = with_states(&c.inputs[4]);
        chatter.missions_answered = true;
        chatter.lines = table(&c.inputs[5], &c.inputs[6], &c.inputs[7]);
        let mut seed = word(&c.inputs[1], 0);
        let got = chatter.pick_line(&row, &mut seed, |sound| sound & mask == 0);
        let pointer = got.map_or(0, |i| LINES_AT + 12 * i as u32);
        assert_eq!(c.output_u32(0), pointer, "case {}", c.index);
        assert_eq!(word(&c.outputs[1], 0), seed, "case {} generator", c.index);
        match got {
            Some(i) => {
                drawn.insert(i);
            }
            None => none += 1,
        }
    }
    assert!(none > 10 && drawn.len() > 8, "none {none} drawn {drawn:?}");
}

/// The cooldown table of `0045cef0.yaml`: the key index, the rows and six rows of seconds.
fn table(keys: &[u8], rows: &[u8], seconds: &[u8]) -> Cooldowns {
    Cooldowns {
        keys: (0..COOLDOWN_SLOTS).map(|i| word(keys, 4 * i)).collect(),
        miss: half(rows, 0) as i16,
        rows: (0..COOLDOWN_SLOTS).map(|i| half(rows, 2 + 2 * i) as i16).collect(),
        seconds: (0..6).map(|i| f32::from_bits(word(seconds, 4 * i))).collect(),
    }
}

/// A message of a case's `0x30` bytes.
fn message_of(b: &[u8]) -> Message {
    Message::from_words(std::array::from_fn(|k| word(b, 4 * k)))
}

/// The bytes of a message.
fn bytes_of(m: &Message) -> Vec<u8> {
    m.to_words().iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// `0x4F16F0`: al and the message.
#[test]
fn fn_004f16f0_classify_a_message() {
    let v = load(include_str!("fn_vectors/004f16f0.vec"), "0x004f16f0");
    assert!(v.cases.len() >= 30, "{}", v.cases.len());
    let mut priorities = std::collections::BTreeSet::new();
    for c in &v.cases {
        let (who, set) = (word(&c.inputs[1], 0), word(&c.inputs[1], 4));
        let mut message = message_of(&c.inputs[0]);
        let got = Chatter::classify(&mut message, |sender| (sender == who).then_some(set));
        assert_eq!(c.output_u32(0) as u8, u8::from(got), "case {}", c.index);
        assert_eq!(c.outputs[1], bytes_of(&message), "case {}", c.index);
        priorities.insert(message.priority);
    }
    assert!(priorities.len() >= 4, "{priorities:?}");
}

/// Where `004f1620.yaml` has the manager's records, and the bytes of one.
const RECORDS_AT: u32 = 0x014C_6B6C;
const RECORD: u32 = 0x24;

/// `0x4F1620`: eax and the two lists.
#[test]
fn fn_004f1620_take_a_record() {
    let v = load(include_str!("fn_vectors/004f1620.vec"), "0x004f1620");
    assert!(v.cases.len() >= 12, "{}", v.cases.len());
    let (mut taken, mut none, mut full) = (0, 0, 0);
    for c in &v.cases {
        let lists = &c.inputs[0];
        let (count, free) = (word(lists, 0x54) as usize, word(lists, 0xB0) as usize);
        assert!(count <= PLAYING_LINES && free <= 3, "case {}: {count} {free}", c.index);
        // A null entry of a list the case filled by its count alone stands as a record past the pool.
        let index = |p: u32| if p == 0 { PLAYING_LINES } else { ((p - RECORDS_AT) / RECORD) as usize };
        let mut chatter = Chatter {
            speaking: (0..count).map(|i| index(word(lists, 4 * i))).collect(),
            silent: (0..free).map(|i| index(word(lists, 0x5C + 4 * i))).collect(),
            ..Chatter::default()
        };
        let got = chatter.take_record();
        let pointer = got.map_or(0, |i| RECORDS_AT + RECORD * i as u32);
        assert_eq!(c.output_u32(0), pointer, "case {}", c.index);
        let mut held = lists.clone();
        if chatter.speaking.len() > count {
            put(&mut held, 4 * count, pointer);
        } else if got.is_some() {
            full += 1;
        }
        put(&mut held, 0x54, chatter.speaking.len() as u32);
        put(&mut held, 0xB0, chatter.silent.len() as u32);
        assert_eq!(c.outputs[1], held, "case {}", c.index);
        match got {
            Some(_) => taken += 1,
            None => none += 1,
        }
    }
    assert!(taken > 5 && none > 0 && full > 0, "taken {taken} none {none} full {full}");
}

/// The walks' callees as `004f13f0.yaml` and `004f1440.yaml` replace them. Each message carries its place in `sender`.
struct Walk {
    speaking: u32,
    said: Vec<u32>,
    cued: Vec<u32>,
}

/// Where the queue of the walks' specs has its messages.
const QUEUED_AT: u32 = 0x014B_AF1C;

impl Saying for Walk {
    fn classify(&mut self, message: &mut Message) -> bool {
        message.priority = message.tail[1];
        message.tail[0] != 0
    }
    fn speaking(&self) -> usize {
        self.speaking as usize
    }
    fn say(&mut self, message: &Message) {
        self.speaking = self.speaking.wrapping_add(message.a14);
        self.said.push(QUEUED_AT + 0x30 * message.sender);
    }
    fn cue_urgent(&mut self, message: &Message) {
        self.cued.push(QUEUED_AT + 0x30 * message.sender);
    }
}

/// The 24 bytes of a spec's log: the number of entries and up to five of them.
fn log_bytes(entries: &[u32]) -> Vec<u8> {
    assert!(entries.len() <= 5, "{entries:x?}");
    let mut out = vec![0u8; 24];
    put(&mut out, 0, entries.len() as u32);
    for (i, &e) in entries.iter().enumerate() {
        put(&mut out, 4 + 4 * i, e);
    }
    out
}

/// The queue of a walk's case: the messages the count covers, each with its place in `sender`.
fn queued(messages: &[u8], count: &[u8], case: u32) -> Vec<Message> {
    let count = (word(count, 0) as i32).max(0) as usize;
    assert!(count <= 4, "case {case}: {count} messages");
    (0..count).map(|i| Message { sender: i as u32, ..message_of(&messages[0x30 * i..0x30 * i + 0x30]) }).collect()
}

/// The queue's bytes after a walk, over the case's: only the words the walk's callees write differ.
fn written(before: &[u8], queue: &[Message]) -> Vec<u8> {
    let mut out = before.to_vec();
    for (i, m) in queue.iter().enumerate() {
        let m = Message { sender: word(before, 0x30 * i), ..*m };
        out[0x30 * i..0x30 * i + 0x30].copy_from_slice(&bytes_of(&m));
    }
    out
}

/// `0x4F13F0`: the calls of say and of the urgent cue, the queue and the number of lines being said.
#[test]
fn fn_004f13f0_say_the_urgent_messages() {
    let v = load(include_str!("fn_vectors/004f13f0.vec"), "0x004f13f0");
    assert!(v.cases.len() >= 45, "{}", v.cases.len());
    let (mut said, mut cued) = (0, 0);
    for c in &v.cases {
        let mut queue = queued(&c.inputs[1], &c.inputs[2], c.index);
        let mut walk = Walk { speaking: word(&c.inputs[3], 0), said: Vec::new(), cued: Vec::new() };
        urgent_walk(&mut queue, &mut walk);
        assert_eq!(c.outputs[0], log_bytes(&walk.said), "case {} said", c.index);
        assert_eq!(c.outputs[1], log_bytes(&walk.cued), "case {} cued", c.index);
        assert_eq!(c.outputs[2], written(&c.inputs[1], &queue), "case {} queue", c.index);
        assert_eq!(word(&c.outputs[3], 0), walk.speaking, "case {}", c.index);
        said += walk.said.len();
        cued += walk.cued.len();
    }
    assert!(said > 10 && cued > 10, "said {said} cued {cued}");
}

/// `0x4F1440`: the calls of say, the queue and the number of lines being said.
#[test]
fn fn_004f1440_say_one_priority() {
    let v = load(include_str!("fn_vectors/004f1440.vec"), "0x004f1440");
    assert!(v.cases.len() >= 45, "{}", v.cases.len());
    let mut said = 0;
    for c in &v.cases {
        let mut queue = queued(&c.inputs[2], &c.inputs[3], c.index);
        let mut walk = Walk { speaking: word(&c.inputs[4], 0), said: Vec::new(), cued: Vec::new() };
        priority_walk(&mut queue, word(&c.inputs[0], 0) as i32, &mut walk);
        assert_eq!(c.outputs[0], log_bytes(&walk.said), "case {} said", c.index);
        assert_eq!(c.outputs[1], written(&c.inputs[2], &queue), "case {} queue", c.index);
        assert_eq!(word(&c.outputs[2], 0), walk.speaking, "case {}", c.index);
        said += walk.said.len();
    }
    assert!(said > 8, "said {said}");
}

/// What a say asks of the audio side, in the order asked.
#[derive(Clone, Debug, PartialEq)]
enum Sent {
    Play(u32, u32, u8),
    Line(u32, u32),
    Cue([u32; 4], f32, u8),
}

/// The audio side of `004f1230.yaml` and `004f1490.yaml`: the cue lookup over the mask, the rest logged.
struct Sounds {
    mask: u32,
    at_1175d12: u8,
    asset: Option<(u16, ChatterAsset)>,
    sent: Vec<Sent>,
}

impl ChatterEngine for Sounds {
    fn cue(&mut self, c: &Cue) {
        self.sent.push(Sent::Cue([c.speaker, c.kind, c.a08, c.a14], c.seconds, c.flag));
    }
    fn stop_line(&mut self, _speaker: u32, _line: u32) {
        unreachable!("saying stops nothing")
    }
    fn request_asset(&mut self, _hash: u32) {
        unreachable!("saying asks for no asset")
    }
    fn release_asset(&mut self, _hash: u32) {
        unreachable!("saying gives no asset back")
    }
    fn open_channels(&mut self) -> [u32; 3] {
        unreachable!("saying opens nothing")
    }
    fn close_channels(&mut self, _channels: [u32; 3]) {
        unreachable!("saying closes nothing")
    }
}

impl LineText for Sounds {
    fn has_string(&self, line: u32) -> bool {
        line & self.mask == 0
    }
}

impl LineOut for Sounds {
    fn play_line(&mut self, speaker: u32, line: u32, at_1175d12: u8) {
        self.sent.push(Sent::Play(speaker, line, at_1175d12));
    }
    fn send_line(&mut self, speaker: u32, line: u32) {
        self.sent.push(Sent::Line(speaker, line));
    }
    fn at_1175d12(&self) -> u8 {
        self.at_1175d12
    }
    fn chatter_asset(&self, _voice: u32) -> Option<(u16, &ChatterAsset)> {
        self.asset.as_ref().map(|(state, asset)| (*state, asset))
    }
}

/// The calls the exe made, as the audio side would have been asked. `audio` is `[0x1175DBC]`.
fn sent_by_the_exe(v: &Vectors, case: usize, output: usize, audio: u32) -> Vec<Sent> {
    let calls = v.calls(case, output).expect("the calls decode");
    calls
        .iter()
        .map(|call| {
            let w: Vec<u32> = call.args.iter().map(|a| a.word).collect();
            match call.stub.as_str() {
                "play" => {
                    assert_eq!((w[0], w[3], w[4], w[6]), (audio, 0, 0, 5), "case {case}");
                    Sent::Play(w[1], w[2], w[5] as u8)
                }
                "event" => {
                    let r = &call.args[0].bytes;
                    let fields = (word(r, 0), word(r, 8), word(r, 12), word(r, 16), r[24]);
                    assert_eq!(fields, (0, 6, 0, (-1.0f32).to_bits(), 1), "case {case}");
                    Sent::Line(word(r, 4), word(r, 20))
                }
                "cue" => {
                    let r = &call.args[0].bytes;
                    let seconds = f32::from_bits(word(r, 12));
                    Sent::Cue([word(r, 0), word(r, 4), word(r, 8), word(r, 20)], seconds, r[16])
                }
                other => panic!("case {case}: a call of {other}"),
            }
        })
        .collect()
}

/// Where the parts of a cooldown table lie that `004f1230.yaml` gives and captures.
const PARTS: [(usize, usize); 7] =
    [(0x000, 0x20), (0x404, 0x20), (0x804, 0x20), (0xA04, 0x2C), (0xC10, 0x12), (0xE20, 0x48), (0x1420, 0x90)];

/// The whole table of the parts a case gives, the rest 0.
fn whole(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0u8; TABLE];
    for (&(at, len), part) in PARTS.iter().zip(parts) {
        assert_eq!(part.len(), len);
        b[at..at + len].copy_from_slice(part);
    }
    b
}

/// The captured parts against the port's table, and that the port wrote nowhere else.
fn assert_parts(exe: &[Vec<u8>], before: &[u8], table: &Cooldowns, book: &CooldownRows, case: u32) {
    let port = write_table(before, table, book);
    let mut rest = port.clone();
    for (&(at, len), part) in PARTS.iter().zip(exe) {
        assert_eq!(part, &port[at..at + len], "case {case}: the table at {at:#x}");
        rest[at..at + len].copy_from_slice(&before[at..at + len]);
    }
    assert_eq!(rest, before, "case {case}: a write outside the captured parts");
}

/// Where `004f1230.yaml` has its row structs' block.
const BLOCK_AT: u32 = 0x014D_1200;

/// `0x4F1230`: al, the audio calls, the generator, both lists, the records and both cooldown tables.
#[test]
fn fn_004f1230_say_a_row() {
    let v = load(include_str!("fn_vectors/004f1230.vec"), "0x004f1230");
    assert!(v.cases.len() >= 45, "{}", v.cases.len());
    let (mut played, mut sent, mut nothing) = (0, 0, 0);
    for c in &v.cases {
        let input = |i: usize| word(&c.inputs[i], 0);
        let block = &c.inputs[8];
        let line = |at: usize| ChatterLine {
            sound: word(block, at),
            at_4: half(block, at + 4) as i16,
            weight: half(block, at + 6) as i16,
            missions: [block[at + 8], block[at + 9], block[at + 10]],
            flags: block[at + 11],
        };
        let row = |at: usize, lines: usize| {
            let n = word(block, at + 0x0C) as usize;
            assert!(n <= 2, "case {}: {n} lines", c.index);
            let kind = word(block, at + 8);
            ChatterRow { conditions: [0xFF; 6], kind, lines: (0..n).map(|i| line(lines + 12 * i)).collect() }
        };
        let asset = ChatterAsset { rows: vec![row(0x10, 0x60), row(0x30, 0xA0)] };
        let count = input(2) as usize;
        assert!(count <= 2, "case {}: {count} rows", c.index);
        let rows: Vec<usize> = (0..count).collect();

        let lists = &c.inputs[9];
        let free = word(lists, 0xB0) as usize;
        assert!(free <= 2 && word(lists, 0x54) == 0, "case {}: {free} free", c.index);
        let index = |p: u32| ((p - RECORDS_AT) / RECORD) as usize;
        let lines_before = whole(&c.inputs[11..18]);
        let kinds_before = whole(&c.inputs[18..25]);
        let (lines, line_rows) = read_table(&lines_before);
        let (kinds, kind_rows) = read_table(&kinds_before);
        let mut durations = Durations::default();
        (durations.keys[0x1E], durations.seconds[0x1E]) = (0x982A_4F1E, 6.0);
        let mut chatter = Chatter {
            silent: (0..free).map(|i| index(word(lists, 0x5C + 4 * i))).collect(),
            lines,
            line_rows,
            kinds,
            kind_rows,
            durations,
            missions_answered: true,
            ..Chatter::default()
        };
        let mut sounds = Sounds {
            mask: input(5),
            at_1175d12: c.inputs[6][0],
            asset: None,
            sent: Vec::new(),
        };
        let mut seed = input(4);
        let message = message_of(&c.inputs[0]);
        let got = chatter.say_row(&message, input(1) as u8 != 0, &asset, &rows, &mut seed, &mut sounds);

        assert_eq!(c.output_u32(0) as u8, u8::from(got), "case {}", c.index);
        assert_eq!(sent_by_the_exe(&v, c.index as usize, 1, input(7)), sounds.sent, "case {}", c.index);
        assert_eq!(word(&c.outputs[2], 0), seed, "case {} generator", c.index);

        let mut held = lists.clone();
        for (i, &record) in chatter.speaking.iter().enumerate() {
            put(&mut held, 4 * i, RECORDS_AT + RECORD * record as u32);
        }
        put(&mut held, 0x54, chatter.speaking.len() as u32);
        put(&mut held, 0xB0, chatter.silent.len() as u32);
        assert_eq!(c.outputs[3], held, "case {} lists", c.index);

        let mut records = c.inputs[10].clone();
        for &i in &chatter.speaking {
            let p = chatter.playing[i];
            let line_at = BLOCK_AT + [0x60, 0xA0][(p.row >> 16) as usize] + 12 * (p.row & 0xFFFF);
            let words = [p.speaker, p.seconds.to_bits(), p.line, p.voice, p.a10, line_at, p.a18, p.a1c, p.kind];
            for (k, w) in words.into_iter().enumerate() {
                put(&mut records, (RECORD as usize) * i + 4 * k, w);
            }
        }
        assert_eq!(c.outputs[4], records, "case {} records", c.index);
        assert_parts(&c.outputs[5..12], &lines_before, &chatter.lines, &chatter.line_rows, c.index);
        assert_parts(&c.outputs[12..19], &kinds_before, &chatter.kinds, &chatter.kind_rows, c.index);
        match sounds.sent.last() {
            Some(Sent::Play(..)) => played += 1,
            Some(Sent::Line(..)) => sent += 1,
            _ => nothing += 1,
        }
    }
    assert!(played > 10 && sent > 3 && nothing > 3, "played {played} sent {sent} nothing {nothing}");
}

/// `0x4F1490`: the asset asked for, and whether `0x4F1230` is called, with which byte and rows.
#[test]
fn fn_004f1490_rows_of_a_message() {
    let v = load(include_str!("fn_vectors/004f1490.vec"), "0x004f1490");
    assert!(v.cases.len() >= 30, "{}", v.cases.len());
    let (mut handed, mut dropped) = (0, 0);
    for c in &v.cases {
        let (inputs, asset, rows) = (&c.inputs[1], &c.inputs[3], &c.inputs[4]);
        let message = message_of(&c.inputs[0]);
        // The registry's stand-in leaves what it was asked in the block; nothing else of the block changes.
        let mut asked = inputs.clone();
        put(&mut asked, 4, message.voice);
        put(&mut asked, 8, CHATTER_TYPE);
        assert_eq!(c.outputs[0], asked, "case {}", c.index);
        let count = word(asset, 0x18) as usize;
        assert!(count <= 4, "case {}: {count} rows", c.index);
        let held = ChatterAsset { rows: (0..count).map(|i| row_of(&rows[20 * i..20 * i + 20])).collect() };
        let sounds = Sounds {
            mask: 0,
            at_1175d12: 0,
            asset: (word(inputs, 0) != 0).then(|| (half(asset, 0x14), held)),
            sent: Vec::new(),
        };
        // The rows have no condition, so no judge is asked.
        let judges = Judges { v: &[], log: RefCell::new(Vec::new()) };
        let got = Chatter::rows_to_say(&message, c.inputs[5][0] != 0, &judges, &sounds);
        let exe = &c.outputs[1];
        match got {
            Some(chosen) => {
                handed += 1;
                assert_eq!(word(exe, 0x1C), 1, "case {}", c.index);
                assert_eq!(word(exe, 4) as u8, u8::from(PLAYED_HERE), "case {}", c.index);
                assert_eq!(word(exe, 8) as usize, chosen.len(), "case {}", c.index);
                for (k, &i) in chosen.iter().enumerate() {
                    assert_eq!(word(exe, 0x0C + 4 * k), ROWS_AT + 20 * i as u32, "case {} row {k}", c.index);
                }
            }
            None => {
                dropped += 1;
                assert_eq!(exe, &vec![0u8; 0x20], "case {}: 0x4F1230 was called", c.index);
            }
        }
    }
    assert!(handed > 10 && dropped > 8, "handed {handed} dropped {dropped}");
}

/// `0x1A53CE0`: the byte `0x4F1490` asks for, as the exe's own evaluator works it out, whatever the environment word.
#[test]
fn fn_01a53ce0_a_line_is_played_here() {
    let v = load(include_str!("fn_vectors/01a53ce0.vec"), "0x01a53ce0");
    assert!(v.cases.len() >= 8, "{}", v.cases.len());
    for c in &v.cases {
        assert_eq!(c.output_u32(0), u32::from(PLAYED_HERE), "case {}", c.index);
    }
}

/// The bytes of one cooldown table.
const TABLE: usize = 0x1824;

/// The port's two views of a table's bytes.
fn read_table(b: &[u8]) -> (Cooldowns, CooldownRows) {
    assert_eq!(b.len(), TABLE);
    let active_count = word(b, 0xA08) as i32;
    let free_count = word(b, 0xC14) as i32;
    assert!((0..=COOLDOWN_ROWS as i32).contains(&active_count), "rows in use: {active_count}");
    assert!((0..=COOLDOWN_ROWS as i32).contains(&free_count), "free rows: {free_count}");
    let table = Cooldowns {
        keys: (0..COOLDOWN_SLOTS).map(|i| word(b, 0x1024 + 4 * i)).collect(),
        rows: (0..COOLDOWN_SLOTS).map(|i| half(b, 0xC22 + 2 * i) as i16).collect(),
        miss: half(b, 0xC20) as i16,
        seconds: (0..COOLDOWN_ROWS).map(|i| f32::from_bits(word(b, 4 + 4 * i))).collect(),
    };
    let book = CooldownRows {
        live: word(b, 0),
        key_of_row: (0..COOLDOWN_ROWS).map(|i| word(b, 0x404 + 4 * i)).collect(),
        active: (0..COOLDOWN_ROWS).map(|i| half(b, 0x804 + 2 * i)).collect(),
        active_miss: half(b, 0xA04),
        active_count,
        free: (0..COOLDOWN_ROWS).map(|i| half(b, 0xA10 + 2 * i)).collect(),
        free_count,
        keys_held: word(b, 0xC1C),
    };
    (table, book)
}

/// The bytes of the table the port now holds, over the bytes the case gave: what the port has no member for must be
/// as it was.
fn write_table(before: &[u8], table: &Cooldowns, book: &CooldownRows) -> Vec<u8> {
    let mut b = before.to_vec();
    put(&mut b, 0, book.live);
    for i in 0..COOLDOWN_ROWS {
        put(&mut b, 4 + 4 * i, table.seconds[i].to_bits());
        put(&mut b, 0x404 + 4 * i, book.key_of_row[i]);
        put16(&mut b, 0x804 + 2 * i, book.active[i]);
        put16(&mut b, 0xA10 + 2 * i, book.free[i]);
    }
    put16(&mut b, 0xA04, book.active_miss);
    put(&mut b, 0xA08, book.active_count as u32);
    put(&mut b, 0xC14, book.free_count as u32);
    put(&mut b, 0xC1C, book.keys_held);
    put16(&mut b, 0xC20, table.miss as u16);
    for i in 0..COOLDOWN_SLOTS {
        put16(&mut b, 0xC22 + 2 * i, table.rows[i] as u16);
        put(&mut b, 0x1024 + 4 * i, table.keys[i]);
    }
    b
}

/// The table the exe left and the port's, word by word. A word of the seconds that is the NaN of an invalid operation
/// is `0xFFC00000` in the exe and `0x7FC00000` on the arm64 machine the tests run on.
fn assert_table(exe: &[u8], port: &[u8], case: u32) {
    assert_eq!(exe.len(), port.len(), "case {case}");
    for off in (0..exe.len()).step_by(4) {
        let (e, p) = (word(exe, off), word(port, off));
        let seconds = (4..4 + 4 * COOLDOWN_ROWS).contains(&off);
        assert!(e == p || (seconds && e == 0xFFC0_0000 && p == 0x7FC0_0000), "case {case}: +{off:#x} {e:08x} {p:08x}");
    }
}

/// Runs `op` on the table of argument `t` of every case and compares the whole table with capture `out`.
fn each_table(v: &Vectors, t: usize, out: usize, mut op: impl FnMut(&mercs2_formats::fn_vectors::Case, &mut Cooldowns, &mut CooldownRows)) -> usize {
    let mut changed = 0;
    for c in &v.cases {
        let (mut table, mut book) = read_table(&c.inputs[t]);
        op(c, &mut table, &mut book);
        let port = write_table(&c.inputs[t], &table, &book);
        assert_table(&c.outputs[out], &port, c.index);
        changed += usize::from(port != c.inputs[t]);
    }
    changed
}

/// `0x4F2560`: the whole table after ageing every row in use.
#[test]
fn fn_004f2560_age_the_rows_in_use() {
    let v = load(include_str!("fn_vectors/004f2560.vec"), "0x004f2560");
    assert!(v.cases.len() >= 30, "{}", v.cases.len());
    let mut ended = std::collections::BTreeSet::new();
    let changed = each_table(&v, 2, 0, |c, table, book| {
        let before = book.active_count;
        table.age(book, f(c, 0, 0));
        ended.insert(before - book.active_count);
    });
    assert!(changed > 15, "{changed}");
    assert!(ended.contains(&0) && ended.contains(&5) && ended.len() >= 4, "rows ended: {ended:?}");
}

/// `0x4F27B0`: eax and the whole table.
#[test]
fn fn_004f27b0_take_a_free_row() {
    let v = load(include_str!("fn_vectors/004f27b0.vec"), "0x004f27b0");
    assert!(v.cases.len() >= 25, "{}", v.cases.len());
    let (mut none, mut taken) = (0, 0);
    each_table(&v, 1, 1, |c, _, book| {
        let row = book.take_row();
        assert_eq!(c.output_u32(0), row as i32 as u32, "case {}", c.index);
        if row == -1 {
            none += 1;
        } else {
            taken += 1;
        }
    });
    assert!(none > 0 && taken > 15, "none {none} taken {taken}");
}

/// `0x4F2810`: the whole table after a key goes in.
#[test]
fn fn_004f2810_put_a_key_in_the_index() {
    let v = load(include_str!("fn_vectors/004f2810.vec"), "0x004f2810");
    assert!(v.cases.len() >= 20, "{}", v.cases.len());
    let changed = each_table(&v, 3, 0, |c, table, book| {
        table.put_key(book, word(&c.inputs[2], 0), half(&c.inputs[0], 0) as i16);
    });
    assert_eq!(changed, v.cases.len());
}

/// `0x4F2860`: al and the whole table after a key comes out.
#[test]
fn fn_004f2860_take_a_key_out_of_the_index() {
    let v = load(include_str!("fn_vectors/004f2860.vec"), "0x004f2860");
    assert!(v.cases.len() >= 20, "{}", v.cases.len());
    let (mut found, mut missed) = (0, 0);
    each_table(&v, 2, 1, |c, table, book| {
        let out = table.unkey(book, word(&c.inputs[0], 0));
        assert_eq!(c.output_u32(0) & 0xFF, u32::from(out), "case {}", c.index);
        if out {
            found += 1;
        } else {
            missed += 1;
        }
    });
    assert!(found > 5 && missed > 3, "found {found} missed {missed}");
}

/// `0x4F2710`: the whole table after the row at a place of the list ends.
#[test]
fn fn_004f2710_end_the_row_at_a_place() {
    let v = load(include_str!("fn_vectors/004f2710.vec"), "0x004f2710");
    assert!(v.cases.len() >= 25, "{}", v.cases.len());
    let changed = each_table(&v, 2, 0, |c, table, book| {
        table.free_row(book, word(&c.inputs[0], 0) as i32);
    });
    assert!(changed > 20, "{changed}");
}

/// `0x4F25C0`: the whole table after a key is held back.
#[test]
fn fn_004f25c0_hold_a_key_back() {
    let v = load(include_str!("fn_vectors/004f25c0.vec"), "0x004f25c0");
    assert!(v.cases.len() >= 28, "{}", v.cases.len());
    let (mut added, mut ended, mut same) = (0, 0, 0);
    each_table(&v, 3, 0, |c, table, book| {
        let before = (book.active_count, table.clone(), book.clone());
        table.set(book, word(&c.inputs[0], 0), f(c, 1, 0));
        if book.active_count > before.0 {
            added += 1;
        } else if book.free_count > before.2.free_count {
            ended += 1;
        } else if *book == before.2 && *table == before.1 {
            same += 1;
        }
    });
    assert!(added > 2 && ended > 2 && same > 2, "added {added} ended {ended} same {same}");
}

/// `0x4F0EE0`: the whole kinds' table after a line of a kind starts.
#[test]
fn fn_004f0ee0_r5_hold_a_kind_back() {
    let v = load(include_str!("fn_vectors/004f0ee0_r5.vec"), "0x004f0ee0");
    assert!(v.cases.len() >= 25, "{}", v.cases.len());
    let changed = each_table(&v, 5, 0, |c, table, book| {
        let (values, keys) = (&c.inputs[3], &c.inputs[4]);
        assert_eq!((values.len(), keys.len()), (4 * DURATION_SLOTS, 4 * DURATION_SLOTS));
        let mut chatter = Chatter {
            kind_cooldowns_on: c.inputs[1][0] != 0,
            duration_miss: f(c, 2, 0),
            durations: Durations {
                keys: (0..DURATION_SLOTS).map(|i| word(keys, 4 * i)).collect(),
                seconds: (0..DURATION_SLOTS).map(|i| f32::from_bits(word(values, 4 * i))).collect(),
            },
            kinds: table.clone(),
            kind_rows: book.clone(),
            ..Chatter::default()
        };
        chatter.hold_kind(word(&c.inputs[0], 0));
        *table = chatter.kinds;
        *book = chatter.kind_rows;
    });
    // Kinds 3 and 5 and a miss with a value change the table; the other rows leave it.
    assert!(changed > 8 && changed < v.cases.len(), "{changed}");
}
