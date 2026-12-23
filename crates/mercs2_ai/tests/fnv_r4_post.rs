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

    /// The bytes of words.
    pub fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// The input of a case's argument `i` as words.
    pub fn words<const N: usize>(c: &Case, i: usize) -> [u32; N] {
        std::array::from_fn(|k| word(&c.inputs[i], 4 * k))
    }

    /// The f32 at `off` of the input of a case's argument `i`.
    pub fn f(c: &Case, i: usize, off: usize) -> f32 {
        f32::from_bits(word(&c.inputs[i], off))
    }
}

use mercs2_ai::post::{
    health_walk, score_4efac0, Chatter, ChatterWorld, Cooldowns, HealthLevel, HealthLevels, HealthWorld, Message, PassSteps,
    PlayerCharacter, Playing, Queue, ScoreWorld, COOLDOWN_SLOTS, HEALTH_RECORDS, QUEUE_MESSAGES,
};
use mercs2_formats::fn_vectors::{Case, Vectors};
use std::cell::{Cell, RefCell};
use support::{bytes, f, load, same_f32, word, words};

/// The bytes of one message.
const MESSAGE: usize = 0x30;

/// `0x4EFA60`: the record's words; `+0x08`, `+0x0C` and `+0x14` keep what they held.
#[test]
fn fn_004efa60_construct_a_line_record() {
    let v = load(include_str!("fn_vectors/004efa60.vec"), "0x004efa60");
    assert_eq!(v.cases.len(), 26);
    for c in &v.cases {
        let w: [u32; 9] = words(c, 0);
        let mut p = Playing {
            speaker: w[0],
            seconds: f32::from_bits(w[1]),
            line: w[2],
            voice: w[3],
            a10: w[4],
            row: w[5],
            a18: w[6],
            a1c: w[7],
            kind: w[8],
        };
        p.construct();
        let got = [p.speaker, p.seconds.to_bits(), p.line, p.voice, p.a10, p.row, p.a18, p.a1c, p.kind];
        assert_eq!(c.outputs[0], bytes(&got), "case {}", c.index);
    }
}

/// `0x4EFA80`: the whole `0x5DC8` bytes of a queue, the player at `+0`, the messages from `+4`, their number at `+0x5DC4`.
#[test]
fn fn_004efa80_new_queue_is_all_zero() {
    let v = load(include_str!("fn_vectors/004efa80.vec"), "0x004efa80");
    assert_eq!(v.cases.len(), 2);
    for c in &v.cases {
        assert!(c.inputs[0].iter().any(|&b| b != 0), "case {}: the block before the call is not zero", c.index);
        let q = Queue::new();
        let mut block = vec![0u8; 0x5DC8];
        block[..4].copy_from_slice(&q.player.to_le_bytes());
        assert!(q.messages.len() <= QUEUE_MESSAGES);
        for (i, m) in q.messages.iter().enumerate() {
            block[4 + i * MESSAGE..4 + (i + 1) * MESSAGE].copy_from_slice(&bytes(&m.to_words()));
        }
        block[0x5DC4..].copy_from_slice(&(q.messages.len() as u32).to_le_bytes());
        assert!(c.outputs[0] == block, "case {}", c.index);
    }
}

/// `0x4B7AB0`: the whole message after the fill, the bytes it does not write included.
#[test]
fn fn_004b7ab0_fill_a_message() {
    let v = load(include_str!("fn_vectors/004b7ab0.vec"), "0x004b7ab0");
    assert!(v.cases.len() > 80, "{}", v.cases.len());
    let (mut urgent, mut calm) = (0, 0);
    for c in &v.cases {
        let mut m = Message::from_words(words(c, 0));
        let arg = |i: usize| c.input_u32(i);
        m.fill(arg(1), [arg(2), arg(3), arg(4), arg(5), arg(6), arg(7), arg(8)], c.input_f32(9));
        assert_eq!(c.outputs[0], bytes(&m.to_words()), "case {}", c.index);
        if arg(8) & 1 != 0 {
            urgent += 1;
        } else {
            calm += 1;
        }
    }
    assert!(urgent > 5 && calm > 5, "urgent {urgent} calm {calm}");
}

/// The cooldown table a case gives: the keys at the slots the spec fills, the rows of those slots and of a miss, and
/// six rows of seconds. A row past the spec's six is 0 in the exe's memory, as in the port's.
fn table(keys: &[u8], rows: &[u8], seconds: &[u8]) -> Cooldowns {
    assert_eq!((keys.len(), rows.len()), (4 * COOLDOWN_SLOTS, 2 + 2 * COOLDOWN_SLOTS));
    let row = |off: usize| i16::from_le_bytes([rows[off], rows[off + 1]]);
    Cooldowns {
        keys: (0..COOLDOWN_SLOTS).map(|i| word(keys, 4 * i)).collect(),
        miss: row(0),
        rows: (0..COOLDOWN_SLOTS).map(|i| row(2 + 2 * i)).collect(),
        seconds: (0..seconds.len() / 4).map(|i| f32::from_bits(word(seconds, 4 * i))).collect(),
    }
}

/// `0x4F0E90`: the seconds of a kind, by the key index, the row of a miss, a negative row and the off byte.
#[test]
fn fn_004f0e90_seconds_a_kind_is_held_back() {
    let v = load(include_str!("fn_vectors/004f0e90.vec"), "0x004f0e90");
    assert!(v.cases.len() > 50, "{}", v.cases.len());
    let mut values = std::collections::BTreeSet::new();
    for c in &v.cases {
        let chatter = Chatter {
            kind_cooldowns_on: c.inputs[2][0] != 0,
            kinds: table(&c.inputs[3], &c.inputs[4], &c.inputs[5]),
            ..Chatter::default()
        };
        let got = chatter.kind_cooldown(c.input_u32(0)).to_bits();
        assert_eq!(c.output_u32(0), got, "case {}", c.index);
        values.insert(got);
    }
    assert!(values.len() >= 6, "values reached: {values:x?}");
}

/// `0x4F0F40`: the seconds of a line.
#[test]
fn fn_004f0f40_seconds_a_line_is_held_back() {
    let v = load(include_str!("fn_vectors/004f0f40.vec"), "0x004f0f40");
    assert!(v.cases.len() > 50, "{}", v.cases.len());
    let mut values = std::collections::BTreeSet::new();
    for c in &v.cases {
        let chatter = Chatter { lines: table(&c.inputs[2], &c.inputs[3], &c.inputs[4]), ..Chatter::default() };
        let got = chatter.line_cooldown(word(&c.inputs[0], 0)).to_bits();
        assert_eq!(c.output_u32(0), got, "case {}", c.index);
        values.insert(got);
    }
    assert!(values.len() >= 6, "values reached: {values:x?}");
}

/// A queue holding `count` messages of zeros, a count past the queue's room standing as a full queue. No row gives a
/// count below 0.
fn queue_of(player: u32, count: u32, case: u32) -> Queue {
    assert!(count <= i32::MAX as u32, "case {case}: a negative count");
    let held = (count as usize).min(QUEUE_MESSAGES);
    Queue { player, messages: vec![Message::default(); held] }
}

/// The captured bytes of the slots `first..first + 2` of a queue that held `before` messages and now is `q`, over the
/// bytes `held` the case put there: only an appended message differs.
fn slots(q: &Queue, before: usize, first: usize, held: &[u8]) -> Vec<u8> {
    assert_eq!(held.len(), 2 * MESSAGE);
    let mut out = held.to_vec();
    if q.messages.len() > before && (first..first + 2).contains(&before) {
        let at = (before - first) * MESSAGE;
        out[at..at + MESSAGE].copy_from_slice(&bytes(&q.messages[before].to_words()));
    }
    out
}

/// `0x4F0FE0`: al, the player's word, the slots at both ends of the queue and the count.
#[test]
fn fn_004f0fe0_offer_a_message_to_a_queue() {
    let v = load(include_str!("fn_vectors/004f0fe0.vec"), "0x004f0fe0");
    assert!(v.cases.len() > 130, "{}", v.cases.len());
    let (mut taken, mut far, mut full) = (0, 0, 0);
    for c in &v.cases {
        let message = Message::from_words(words(c, 0));
        let sender = [f(c, 2, 0), f(c, 2, 4), f(c, 2, 8)];
        let player = word(&c.inputs[3], 0);
        assert!(player <= 1, "case {}: player {player}", c.index);
        let ears = 12 * player as usize;
        let listening = [f(c, 7, ears), f(c, 7, ears + 4), f(c, 7, ears + 8)];
        let count = word(&c.inputs[6], 0);
        let mut q = queue_of(player, count, c.index);
        let before = q.messages.len();
        let got = q.offer(&message, listening, sender);
        assert_eq!(c.output_u32(0) & 0xFF, u32::from(got), "case {}", c.index);
        assert_eq!(c.outputs[1], q.player.to_le_bytes(), "case {}", c.index);
        assert_eq!(c.outputs[2], slots(&q, before, 0, &c.inputs[4]), "case {}: first slots", c.index);
        let mut tail = slots(&q, before, 498, &c.inputs[5]);
        tail.extend_from_slice(&(count.wrapping_add(u32::from(got))).to_le_bytes());
        assert_eq!(c.outputs[3], tail, "case {}: last slots and count", c.index);
        assert_eq!(q.messages.len(), before + usize::from(got), "case {}", c.index);
        match (got, before >= QUEUE_MESSAGES) {
            (true, _) => taken += 1,
            (false, true) => full += 1,
            (false, false) => far += 1,
        }
    }
    assert!(taken > 20 && far > 20 && full >= 3, "taken {taken} far {far} full {full}");
}

/// The world a row of `0x4F10D0` gives, keeping the guid it was asked about.
struct Row<'a> {
    case: &'a Case,
    asked: Cell<Option<u32>>,
}

impl ChatterWorld for Row<'_> {
    fn position(&self, guid: u32) -> Option<[f32; 3]> {
        self.asked.set(Some(guid));
        let c = self.case;
        (c.inputs[6][0] != 0).then(|| [f(c, 6, 4), f(c, 6, 8), f(c, 6, 12)])
    }

    fn listening_point(&self, player: u32) -> [f32; 3] {
        assert!(player <= 1, "case {}: player {player}", self.case.index);
        let at = 12 * player as usize;
        [f(self.case, 14, at), f(self.case, 14, at + 4), f(self.case, 14, at + 8)]
    }

    fn player_count(&self) -> i32 {
        word(&self.case.inputs[5], 0) as i32
    }
}

/// `0x4F10D0`: al, the guid the place was asked of, and both queues' first slots and counts.
#[test]
fn fn_004f10d0_post_a_message() {
    let v = load(include_str!("fn_vectors/004f10d0.vec"), "0x004f10d0");
    assert!(v.cases.len() > 110, "{}", v.cases.len());
    let (mut taken, mut held_back, mut nowhere, mut both) = (0, 0, 0, 0);
    for c in &v.cases {
        let message = Message::from_words(words(c, 0));
        let counts = [word(&c.inputs[10], 0), word(&c.inputs[13], 0)];
        let mut chatter = Chatter {
            kind_cooldowns_on: c.inputs[1][0] != 0,
            kinds: table(&c.inputs[2], &c.inputs[3], &c.inputs[4]),
            queues: [
                queue_of(word(&c.inputs[8], 0), counts[0], c.index),
                queue_of(word(&c.inputs[11], 0), counts[1], c.index),
            ],
            ..Chatter::default()
        };
        let before = [chatter.queues[0].messages.len(), chatter.queues[1].messages.len()];
        let world = Row { case: c, asked: Cell::new(None) };
        let got = chatter.post(&message, &world);
        assert_eq!(c.output_u32(0) & 0xFF, u32::from(got), "case {}", c.index);
        let seen = match world.asked.get() {
            Some(guid) => guid.to_le_bytes().to_vec(),
            None => c.inputs[7].clone(),
        };
        assert_eq!(c.outputs[1], seen, "case {}: the guid asked for", c.index);
        let mut grew = 0;
        // The captured slots and count of each queue: (output, output, the input the slots started as).
        for (i, (queue, (slot_output, count_output, held))) in chatter.queues.iter().zip([(2, 3, 9), (4, 5, 12)]).enumerate() {
            let added = queue.messages.len() - before[i];
            grew += added;
            assert_eq!(c.outputs[slot_output], slots(queue, before[i], 0, &c.inputs[held]), "case {}: queue {i} slots", c.index);
            let count = counts[i].wrapping_add(added as u32);
            assert_eq!(c.outputs[count_output], count.to_le_bytes(), "case {}: queue {i} count", c.index);
        }
        if got {
            taken += 1;
        }
        if grew == 2 {
            both += 1;
        }
        match world.asked.get() {
            None => held_back += 1,
            Some(_) if c.inputs[6][0] == 0 => nowhere += 1,
            Some(_) => {}
        }
    }
    assert!(taken > 20 && held_back > 3 && nowhere > 3 && both > 3, "taken {taken} held {held_back} nowhere {nowhere} both {both}");
}

/// The words of a message that the exe's builders write: `+0x00..+0x10`, `+0x1C..+0x28`, `+0x2C` and bit 0 of `+0x2D`.
/// The rest of the recorded message is what the builder's stack held.
fn written(w: [u32; 12]) -> [u32; 10] {
    [w[0], w[1], w[2], w[3], w[4], w[7], w[8], w[9], w[10], w[11] & 0x1FF]
}

/// The messages a row posted, as the stub on `0x4F10D0` recorded them, in order.
fn recorded(v: &Vectors, position: usize, output: usize) -> Vec<[u32; 10]> {
    let calls = v.calls(position, output).expect("the calls decode");
    calls
        .iter()
        .map(|call| {
            assert_eq!(call.stub, "post", "row {position}");
            let b = &call.args[0].bytes;
            written(std::array::from_fn(|i| word(b, 4 * i)))
        })
        .collect()
}

/// A world for the health levels and the vehicle remarks. Every sender stands at the first player's listening point, so
/// what the manager posts lands in its first queue.
#[derive(Default)]
struct Person {
    health: Option<(f32, f32)>,
    owner: u32,
    damaged: bool,
    class: u32,
    asked_health: RefCell<Vec<u32>>,
    asked_owner: RefCell<Vec<u32>>,
    asked_damage: RefCell<Vec<u32>>,
    asked_class: RefCell<Vec<u32>>,
}

impl ChatterWorld for Person {
    fn position(&self, _: u32) -> Option<[f32; 3]> {
        Some([0.0; 3])
    }

    fn listening_point(&self, _: u32) -> [f32; 3] {
        [0.0; 3]
    }

    fn player_count(&self) -> i32 {
        1
    }
}

impl HealthWorld for Person {
    fn health(&self, guid: u32) -> Option<(f32, f32)> {
        self.asked_health.borrow_mut().push(guid);
        self.health
    }

    fn link_owner(&self, guid: u32) -> u32 {
        self.asked_owner.borrow_mut().push(guid);
        self.owner
    }

    fn tick_damaged(&self, guid: u32) -> bool {
        self.asked_damage.borrow_mut().push(guid);
        self.damaged
    }

    fn vehicle_class(&self, guid: u32) -> u32 {
        self.asked_class.borrow_mut().push(guid);
        self.class
    }

    fn player_characters(&self) -> Vec<PlayerCharacter> {
        Vec::new()
    }
}

/// The messages the port's manager put in its first queue.
fn posted(chatter: &Chatter) -> Vec<[u32; 10]> {
    chatter.queues[0].messages.iter().map(|m| written(m.to_words())).collect()
}

/// `0x4EFC90`: the level written, what was asked of whom, and the messages.
#[test]
fn fn_004efc90_health_level_and_its_remarks() {
    let v = load(include_str!("fn_vectors/004efc90.vec"), "0x004efc90");
    assert!(v.cases.len() > 100, "{}", v.cases.len());
    let mut kinds = std::collections::BTreeSet::new();
    let mut levels = std::collections::BTreeSet::new();
    for (n, c) in v.cases.iter().enumerate() {
        let guid = word(&c.inputs[0], 0);
        let mut record = HealthLevel { guid, level: c.inputs[0][4] as i8, a05: c.inputs[0][5] };
        let index = word(&c.inputs[3], 0) as i32;
        assert!(index < 2, "case {}: index {index}", c.index);
        let owner = usize::try_from(index).map_or(0, |i| {
            let row = word(&c.inputs[5], 4 * i) as usize;
            assert!(row < 2, "case {}: row {row}", c.index);
            word(&c.inputs[6], 4 * row)
        });
        let world = Person {
            health: (word(&c.inputs[1], 0) != 0).then(|| (f(c, 4, 0), f(c, 4, 4))),
            owner,
            damaged: word(&c.inputs[2], 0) != 0,
            ..Person::default()
        };
        let mut chatter = Chatter::default();
        chatter.health_level(&mut record, &world);
        let mut after = c.inputs[0].clone();
        after[4] = record.level as u8;
        assert_eq!(c.outputs[0], after, "case {}: the record", c.index);
        assert_eq!(recorded(&v, n, 1), posted(&chatter), "case {}: the messages", c.index);
        // The asked words: health (guid), tick row (owner), a third the run does not reach, the link index (guid).
        let mut asked = c.inputs[7].clone();
        for (at, list) in [(0, &world.asked_health), (4, &world.asked_damage), (12, &world.asked_owner)] {
            if let Some(&g) = list.borrow().first() {
                asked[at..at + 4].copy_from_slice(&g.to_le_bytes());
            }
        }
        assert_eq!(c.outputs[2], asked, "case {}: what was asked", c.index);
        levels.insert(record.level);
        kinds.extend(posted(&chatter).iter().map(|m| m[1]));
    }
    assert_eq!(levels.into_iter().collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(kinds.len(), 4, "every kind is posted: {kinds:x?}");
}

/// The table row and the test a row of `0x4EFAC0` gives.
struct Score<'a> {
    case: &'a Case,
    asked: RefCell<Vec<(usize, u32)>>,
}

impl ScoreWorld for Score<'_> {
    fn row_17bc778(&self, guid: u32) -> Option<u32> {
        self.asked.borrow_mut().extend([(0, guid), (4, 0x017B_C778)]);
        (word(&self.case.inputs[1], 0) != 0).then(|| word(&self.case.inputs[3], 8))
    }

    fn test_4f17e0(&self, object: u32) -> bool {
        self.asked.borrow_mut().push((8, object));
        self.case.inputs[2][0] != 0
    }
}

/// `0x4EFAC0` (the list's `0x4EFAC6`): xmm0, the table and guid looked up and the word tested.
#[test]
fn fn_004efac0_score_of_a_row() {
    let v = load(include_str!("fn_vectors/004efac6.vec"), "0x004efac0");
    assert!(v.cases.len() > 30, "{}", v.cases.len());
    let mut values = std::collections::BTreeSet::new();
    for c in &v.cases {
        let world = Score { case: c, asked: RefCell::new(Vec::new()) };
        let got = score_4efac0(c.input_u32(0), &world);
        assert_eq!(c.output_u32(0), got.to_bits(), "case {}", c.index);
        let mut asked = c.inputs[4].clone();
        for &(at, w) in world.asked.borrow().iter() {
            asked[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }
        assert_eq!(c.outputs[1], asked, "case {}: what was asked", c.index);
        values.insert(got.to_bits());
    }
    assert_eq!(values.len(), 3, "{values:x?}");
}

/// `0x4EFB60`: both waits, the vehicle asked about and the message.
#[test]
fn fn_004efb60_vehicle_remarks() {
    let v = load(include_str!("fn_vectors/004efb60.vec"), "0x004efb60");
    assert!(v.cases.len() > 100, "{}", v.cases.len());
    let (mut three, mut five, mut none) = (0, 0, 0);
    for (n, c) in v.cases.iter().enumerate() {
        let world = Person { class: word(&c.inputs[3], 0), ..Person::default() };
        let mut chatter = Chatter { class5_wait: f(c, 5, 0), class3_wait: f(c, 5, 4), ..Chatter::default() };
        chatter.vehicle_remarks(c.input_u32(0), c.input_u32(1), c.input_f32(2), &world);
        assert!(same_f32(word(&c.outputs[1], 0), chatter.class5_wait), "case {}: the class 5 wait", c.index);
        assert!(same_f32(word(&c.outputs[1], 4), chatter.class3_wait), "case {}: the class 3 wait", c.index);
        let asked = world.asked_class.borrow();
        assert!(!asked.is_empty() && asked.iter().all(|&g| g == c.input_u32(1)), "case {}", c.index);
        assert_eq!(c.outputs[2], asked[0].to_le_bytes(), "case {}: the vehicle asked about", c.index);
        let messages = posted(&chatter);
        assert_eq!(recorded(&v, n, 0), messages, "case {}: the message", c.index);
        match (messages.is_empty(), world.class) {
            (false, 3) => three += 1,
            (false, _) => five += 1,
            (true, _) => none += 1,
        }
    }
    assert!(three > 5 && five > 3 && none > 10, "three {three} five {five} none {none}");
}

/// The address of the pool's record `i` in the specs of `0x4EFF40` and `0x4EFFD0`.
fn record_address(i: usize) -> u32 {
    assert!(i < HEALTH_RECORDS, "record {i}");
    0x017C_9400 + 8 * i as u32
}

/// The pool a row gives: `words` are the 14 words from `0xDCEB44`, `records` the four records' bytes.
fn pool(words: &[u8], records: &[u8], case: u32) -> HealthLevels {
    let index = |off: usize| {
        let a = word(words, off);
        (0..HEALTH_RECORDS).find(|&i| record_address(i) == a)
    };
    let mut p = HealthLevels {
        in_use: word(words, 0x14) as usize,
        free_count: word(words, 0x30) as usize,
        ..HealthLevels::default()
    };
    assert!(p.in_use <= HEALTH_RECORDS && p.free_count <= HEALTH_RECORDS, "case {case}: counts");
    for i in 0..HEALTH_RECORDS {
        // A list's entry past its count may hold anything; one below it is a record's address.
        p.active[i] = index(4 * i).unwrap_or(0);
        p.free[i] = index(0x1C + 4 * i).unwrap_or(0);
        assert!(i >= p.in_use || index(4 * i).is_some(), "case {case}: a use entry");
        assert!(i >= p.free_count || index(0x1C + 4 * i).is_some(), "case {case}: a free entry");
        let r = &records[8 * i..8 * i + 8];
        p.records[i] = HealthLevel { guid: word(r, 0), level: r[4] as i8, a05: r[5] };
    }
    p
}

/// The pool's words after a call: the port's two counts and the entries below them over the bytes before. Past a count
/// the exe leaves stale entries that nothing reads; `0x4EFFD0`'s moves can change them, so they are compared only where
/// no record was freed.
fn pool_words_agree(exe: &[u8], before: &[u8], p: &HealthLevels, freed: bool, case: u32) {
    for (off, list, count, count_off) in [(0, &p.active, p.in_use, 0x14), (0x1C, &p.free, p.free_count, 0x30)] {
        assert_eq!(word(exe, count_off), count as u32, "case {case}: count at {count_off:#x}");
        for (i, &record) in list.iter().enumerate() {
            if i < count {
                assert_eq!(word(exe, off + 4 * i), record_address(record), "case {case}: entry {i} of the list at {off:#x}");
            } else if !freed {
                assert_eq!(word(exe, off + 4 * i), word(before, off + 4 * i), "case {case}: entry {i} past the count");
            }
        }
    }
    for off in [0x10, 0x18, 0x2C, 0x34] {
        assert_eq!(word(exe, off), word(before, off), "case {case}: the word at {off:#x}");
    }
}

/// `0x4EFF40`: the record given, the pool, the records and whether the new one was looked at.
#[test]
fn fn_004eff40_record_of_a_person() {
    let v = load(include_str!("fn_vectors/004eff40.vec"), "0x004eff40");
    assert!(v.cases.len() > 70, "{}", v.cases.len());
    let (mut found, mut taken, mut unlisted) = (0, 0, 0);
    for (n, c) in v.cases.iter().enumerate() {
        let guid = c.input_u32(0);
        let mut chatter = Chatter { levels: pool(&c.inputs[1], &c.inputs[2], c.index), ..Chatter::default() };
        let listed = chatter.levels.find(guid);
        let in_use = chatter.levels.in_use;
        // Level 6 without a health row and no link: the look at a new record changes nothing the stub does not.
        let world = Person::default();
        let got = chatter.health_record(guid, &world).unwrap_or_else(|| panic!("case {}: no record", c.index));
        assert_eq!(c.output_u32(0), record_address(got), "case {}", c.index);
        let calls = v.calls(n, 1).expect("the calls decode");
        let looked = world.asked_health.borrow().clone();
        match listed {
            Some(_) => {
                assert!(calls.is_empty() && looked.is_empty(), "case {}: a listed record is not looked at", c.index);
                found += 1;
            }
            None => {
                assert_eq!((calls.len(), looked), (1, vec![guid]), "case {}", c.index);
                assert_eq!(calls[0].args[0].word, record_address(got), "case {}: the record looked at", c.index);
                let r = chatter.levels.records[got];
                assert_eq!(calls[0].args[0].bytes[..6], [bytes(&[r.guid]), vec![r.level as u8, r.a05]].concat(), "case {}", c.index);
                if in_use < HEALTH_RECORDS {
                    taken += 1;
                } else {
                    unlisted += 1;
                }
            }
        }
        pool_words_agree(&c.outputs[2], &c.inputs[1], &chatter.levels, false, c.index);
        let mut records = c.inputs[2].clone();
        if listed.is_none() {
            let r = chatter.levels.records[got];
            records[8 * got..8 * got + 4].copy_from_slice(&r.guid.to_le_bytes());
            records[8 * got + 4] = r.level as u8;
            records[8 * got + 5] = r.a05;
        }
        assert_eq!(c.outputs[3], records, "case {}: the records", c.index);
    }
    assert!(found > 10 && taken > 10 && unlisted > 0, "found {found} taken {taken} unlisted {unlisted}");
}

/// `0x4EFFD0` (the slot body `0x538F10`): the two lists after the records of those not seen are freed.
#[test]
fn fn_004effd0_free_the_unseen() {
    let v = load(include_str!("fn_vectors/004effd0.vec"), "0x004effd0");
    assert!(v.cases.len() > 90, "{}", v.cases.len());
    let (mut none, mut one, mut several) = (0, 0, 0);
    for c in &v.cases {
        let count = c.input_u32(1) as usize;
        assert!(count <= 4, "case {}: count {count}", c.index);
        let seen: Vec<u32> = (0..count).map(|i| word(&c.inputs[0], 4 * i)).collect();
        let mut p = pool(&c.inputs[2], &c.inputs[3], c.index);
        let before = p.in_use;
        p.free_unseen(&seen);
        match before - p.in_use {
            0 => none += 1,
            1 => one += 1,
            _ => several += 1,
        }
        pool_words_agree(&c.outputs[0], &c.inputs[2], &p, before != p.in_use, c.index);
    }
    assert!(none > 5 && one > 5 && several > 5, "none {none} one {one} several {several}");
}

/// The calls of the port's walk, in the shape of the stubs' records: (callee, its words).
struct Steps {
    in_use: usize,
    calls: Vec<(&'static str, Vec<u32>)>,
}

impl PassSteps for Steps {
    fn vehicle_remarks(&mut self, guid: u32, seat: u32, dt: f32) {
        assert!(dt > 0.0 || dt.is_nan(), "a walk that runs has dt above 0 or not a number: {dt}");
        self.calls.push(("vehicle", vec![guid, seat]));
    }

    fn health_record(&mut self, guid: u32) -> Option<usize> {
        self.calls.push(("record", vec![guid]));
        Some(0x017C_9900)
    }

    fn health_level(&mut self, record: usize) {
        self.calls.push(("level", vec![record as u32]));
    }

    fn records_in_use(&self) -> usize {
        self.in_use
    }

    fn free_unseen(&mut self, seen: &[u32]) {
        let mut words = seen.to_vec();
        words.push(seen.len() as u32);
        self.calls.push(("free", words));
    }
}

/// `0x4F0070`: the callees in order with their arguments.
#[test]
fn fn_004f0070_walk_the_players() {
    let v = load(include_str!("fn_vectors/004f0070.vec"), "0x004f0070");
    assert!(v.cases.len() > 100, "{}", v.cases.len());
    let (mut idle, mut vehicles, mut frees) = (0, 0, 0);
    for (n, c) in v.cases.iter().enumerate() {
        let rows = word(&c.inputs[1], 0) as usize;
        assert!(rows <= 4, "case {}: {rows} rows", c.index);
        // Arguments: dt, rows, in use, the two objects, their vtable, the four player records.
        let control = |object: u32| match object {
            0 => None,
            0x017C_9800 => Some(word(&c.inputs[3], 0x04)),
            0x017C_9810 => Some(word(&c.inputs[3], 0x14)),
            other => panic!("case {}: object {other:#x}", c.index),
        };
        let players: Vec<PlayerCharacter> = (0..rows)
            .map(|i| {
                let p = &c.inputs[5 + i];
                // The fourth record is too short for a seat: it has no object and so none is read.
                let seat = if i < 3 { word(p, 0x11C) } else { 0 };
                PlayerCharacter { guid: word(p, 0x20), control: control(word(p, 0x08)), seat }
            })
            .collect();
        let mut steps = Steps { in_use: word(&c.inputs[2], 0) as usize, calls: Vec::new() };
        health_walk(&players, c.input_f32(0), &mut steps);
        let exe: Vec<(String, Vec<u32>)> = v
            .calls(n, 0)
            .expect("the calls decode")
            .iter()
            .map(|call| {
                let words = match call.stub.as_str() {
                    "free" => {
                        let count = call.args[1].word;
                        assert!(count <= 4, "case {}: {count} guids", c.index);
                        let mut w: Vec<u32> = (0..count as usize).map(|i| word(&call.args[0].bytes, 4 * i)).collect();
                        w.push(count);
                        w
                    }
                    _ => call.args.iter().map(|a| a.word).collect(),
                };
                (call.stub.clone(), words)
            })
            .collect();
        let port: Vec<(String, Vec<u32>)> = steps.calls.iter().map(|(s, w)| (s.to_string(), w.clone())).collect();
        assert_eq!(exe, port, "case {}", c.index);
        if port.is_empty() {
            idle += 1;
        }
        vehicles += port.iter().filter(|x| x.0 == "vehicle").count();
        frees += port.iter().filter(|x| x.0 == "free").count();
    }
    assert!(idle > 5 && vehicles > 10 && frees > 5, "idle {idle} vehicles {vehicles} frees {frees}");
}

/// `0x4EFE40`: what the constructor leaves in the members the port has.
#[test]
fn fn_004efe40_construct_the_manager() {
    let v = load(include_str!("fn_vectors/004efe40.vec"), "0x004efe40");
    assert_eq!(v.cases.len(), 2);
    for c in &v.cases {
        let chatter = Chatter::default();
        assert_eq!(c.output_u32(0), 0x014B_AF08, "case {}", c.index);
        // +0: the vtable; +4: bits 0 and 1 cleared, the rest kept (the port's byte starts at 0).
        assert_eq!(word(&c.outputs[1], 0), 0x00BB_04B8, "case {}", c.index);
        assert_eq!(c.outputs[1][4], c.inputs[0][4] & !3, "case {}", c.index);
        assert_eq!(chatter.a04, 0);
        for (i, (head, count)) in [(2, 3), (4, 5)].into_iter().enumerate() {
            let q = &chatter.queues[i];
            assert_eq!(c.outputs[head][..4], q.player.to_le_bytes(), "case {}: queue {i}", c.index);
            assert!(c.outputs[head][4..].iter().all(|&b| b == 0) && q.messages.is_empty(), "case {}: queue {i}", c.index);
            assert_eq!(c.outputs[count], (q.messages.len() as u32).to_le_bytes(), "case {}: queue {i}", c.index);
        }
        // The lists: sentinel, count, capacity.
        assert_eq!(c.outputs[6], bytes(&[0, chatter.speaking.len() as u32, 20]), "case {}: in use", c.index);
        assert_eq!(c.outputs[7], bytes(&[0, chatter.silent.len() as u32, 20]), "case {}: free", c.index);
        for (i, line) in chatter.playing.iter().enumerate() {
            let at = 0x24 * i;
            let mut record: [u32; 9] = std::array::from_fn(|k| word(&c.inputs[5], at + 4 * k));
            for k in [0, 1, 4, 6, 7, 8] {
                record[k] = [line.speaker, line.seconds.to_bits(), 0, 0, line.a10, 0, line.a18, line.a1c, line.kind][k];
            }
            assert_eq!(c.outputs[8][at..at + 0x24], bytes(&record), "case {}: record {i}", c.index);
        }
        for (miss, keys, table) in [(9, 10, &chatter.lines), (11, 12, &chatter.kinds)] {
            assert_eq!(c.outputs[miss], table.miss.to_le_bytes(), "case {}", c.index);
            assert_eq!(c.outputs[keys], bytes(&table.keys), "case {}", c.index);
        }
        let mut poll = chatter.at_ef7c.to_le_bytes().to_vec();
        poll.push(chatter.at_ef80);
        assert_eq!(c.outputs[13], poll, "case {}: +0xEF7C", c.index);
        assert_eq!(c.outputs[14], chatter.missions, "case {}: +0xF004", c.index);
        assert_eq!(c.outputs[15][0], chatter.at_f244, "case {}", c.index);
        assert_eq!(c.outputs[15][1], u8::from(chatter.locked), "case {}", c.index);
        assert_eq!(c.outputs[15][4..8], chatter.quiet.to_le_bytes(), "case {}", c.index);
        assert_eq!(c.outputs[15][8..12], chatter.quiet_for.to_le_bytes(), "case {}", c.index);
        assert_eq!(c.outputs[16], chatter.duration_miss.to_le_bytes(), "case {}", c.index);
    }
}
