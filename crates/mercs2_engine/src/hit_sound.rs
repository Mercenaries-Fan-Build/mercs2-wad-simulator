//! Reader 5 of the hit ring (`0x5FCE10`, called by the sound translator's update `0x5FDA10` at `0x5FDB69` for each record; the ring's
//! bit 4 by elimination, INFERRED): the hit sound (HANDOVER_IMPACT_17R section 2, HANDOVER_IMPACT_19T section 4).
//!
//! 1. The guard `0x5FD170`: matrix A's cell (row = the record's `+0x4C`, column = the round's DamageKey) with a non-zero fourth
//!    dword (`+0x0C`) skips the record's sound and posts `{round guid, that dword, 1.0, 20.0}` to the translator's 3-slot list
//!    (`0x5FF9A0`).
//! 2. The force: the ModifierKey matrix's cell (row = the hit thing's ModifierKey, `0x5FD310` -> `0x606420` -> `0x631FB0`, column =
//!    the DamageKey) above 0.0 sets the flag the cue start takes (`0x5FCEF1`..`0x5FCF2F`).
//! 3. The cue start `0x5FD360` -> `0x4E2FC0` -> (`0x5FC900` -> `0x6B9770`: a 16-entry cache of recent `{key, key, flag, cue}`
//!    answers, which matches its pair in either key order) -> `0x632D80` = the material key table `0x6340E0`
//!    (HANDOVER_READS_7I section 1): the keys are the SoundKey of the round (its template's `SoundKey` row) and the SoundKey of the
//!    hit thing (`0x5FD210` -> `0x632150`: the `SoundKey` record of the struck part, else its default; the terrain key of a
//!    terrain cell).
//! 4. A cue that started goes into the 3-slot list as `{.., 1.0, force}` (`0x5FCF69`).
//!
//! Not read: what the 3-slot list's consumer does with its entries (so no sound plays from them), the cue cache's miss path past
//! `0x632D80` (`0x631DA0`), the registers `0x5FF9A0` takes besides its two floats, and the structure of `0x5FD210` for a record whose
//! `+0x08` / `+0x10` words are not -1.

use mercs2_combat::damage::ModifierMatrix;
use mercs2_combat::projectile::HitMessage;
use mercs2_decal::table::{DecalMatrix, ParticleMatrix};

/// `[0xB9B980]`, the 20.0 the guard posts, and `fld1`: the two floats of that post. Their meaning is not proven.
pub const GUARD_FLOATS: (f32, f32) = (1.0, 20.0);

/// One entry of the translator's 3-slot list (`0x5FF9A0`): four words `{guid, cue, float, float}` (`0x5FCF56`..`0x5FCF69`: `esi` the
/// first word, `edx` the cue the cue start `0x5FD360` returned or the guard's matrix word, the stack floats `1.0` and the force /
/// `20.0`). `at` is the port's own: where the hit landed, which the exe's consumer would take from the guid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlotEntry {
    pub guid: u32,
    pub word: u32,
    pub first: f32,
    pub second: f32,
    pub at: [f32; 3],
}

/// The translator's 3-slot list at `translator + 0x4C` (`0x5FF9A0`; the reset `0x5FD920`, once per update before the readers,
/// zeroes the count `+0x4C`, the tracked minimum `+0x80` and its index `+0x84`). With fewer than 3 entries a post is appended, and
/// lowers the tracked minimum only when its second float is below it. With 3, a post whose second float is above the tracked minimum
/// (and not equal) replaces the entry at the tracked index, and the rescan at the end of `0x5FF9A0` for a new minimum finds no entry below the
/// old one, so the minimum and its index stay as they were. Read from the decompile; the minimum starts at 0.0 each update, so a
/// non-negative second float never lowers it: the fourth post in one update replaces entry 0.
///
/// The translator holds a second list of the same shape at `+0x10` (minimum `+0x44`, index `+0x48`), which the same reset zeroes:
/// [`Self::contact`] works on that one.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct HitSoundList {
    entries: Vec<SlotEntry>,
    min: f32,
    min_index: usize,
}

impl HitSoundList {
    /// `0x5FD920`: the list's part of the translator's per-update reset.
    pub fn reset(&mut self) {
        *self = HitSoundList::default();
    }

    /// `0x5FF9A0`.
    pub fn post(&mut self, e: SlotEntry) {
        if self.entries.len() < 3 {
            if e.second < self.min {
                self.min = e.second;
                self.min_index = self.entries.len();
            }
            self.entries.push(e);
            return;
        }
        if self.min <= e.second && e.second != self.min {
            self.entries[self.min_index] = e;
            if let Some(lower) = self.entries.iter().position(|x| x.second < self.min) {
                self.min = self.entries[lower].second;
                self.min_index = lower;
            }
        }
    }

    pub fn entries(&self) -> &[SlotEntry] {
        &self.entries
    }
}

/// What reader 5 did with one record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    /// The guard skipped the record: matrix A's `+0x0C` word.
    Guarded(u32),
    /// The cue the material key table gives for the pair of keys (0: none), and the force flag.
    Cue { cue: u32, force: bool, keys: (u32, u32) },
}

/// `0x6340E0` on the pair in the order `(a, b)`, else `(b, a)` when that cell is 0 (`0x6B9770` matches either order; the table holds
/// one triangle). INFERRED: that the first order tried is (round, thing).
pub fn pair_cue(table: &ParticleMatrix, a: u32, b: u32) -> u32 {
    match table.cell(a, b) {
        Some([v, _]) if v != 0 => v,
        _ => table.cell(b, a).map_or(0, |c| c[0]),
    }
}

/// Reader 5 on one record. `round_key` and `object_key` are the SoundKeys of the round and of the hit thing.
pub fn read(
    m: &HitMessage,
    matrix_a: &DecalMatrix,
    modifier: &ModifierMatrix,
    table: &ParticleMatrix,
    round_key: u32,
    object_key: u32,
    list: &mut HitSoundList,
) -> Outcome {
    if let Some(cell) = matrix_a.cell(m.particle_key, m.damage_key) {
        if cell[3] != 0 {
            list.post(SlotEntry { guid: m.round, word: cell[3], first: GUARD_FLOATS.0, second: GUARD_FLOATS.1, at: m.pos });
            return Outcome::Guarded(cell[3]);
        }
    }
    let force_value = modifier.cell(m.surface_key, m.damage_key).unwrap_or(0.0);
    let force = force_value > 0.0;
    let cue = pair_cue(table, round_key, object_key);
    if cue != 0 {
        list.post(SlotEntry { guid: m.hit, word: cue, first: 1.0, second: force_value, at: m.pos });
    }
    Outcome::Cue { cue, force, keys: (round_key, object_key) }
}

/// `[0xB9B664]` and `[0xB9B700]`: the first float of the post `0x005FCF80` makes is `ONE - OFFSET / (f38 + OFFSET)`.
const CONTACT_ONE: f32 = 1.0;
const CONTACT_OFFSET: f32 = 5.0;

/// The record `0x005FCF80` reads: two objects and, for each, the words its key is looked up with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactRecord {
    /// `+0x04`: the first object's guid; the post is made under it.
    pub a: u32,
    /// `+0x08`: the second object's guid.
    pub b: u32,
    /// `+0x0C` and `+0x10`: the word of each side.
    pub word_a: u32,
    pub word_b: u32,
    /// `+0x14` and `+0x1A`: six bytes of each side, a `u32` and a `u16`.
    pub part_a: (u32, u16),
    pub part_b: (u32, u16),
    /// `+0x38`.
    pub f38: f32,
    /// `+0x3C` and `+0x40`: the column and row keys of the table `0x00632360`.
    pub column_key: u32,
    pub row_key: u32,
}

/// What `0x005FCF80` calls on one of the two objects: its virtual `+0x60` (a float) and `+0xE0` (a kind).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactObject {
    pub force: f32,
    pub kind: u32,
}

/// The calls of `0x005FCF80` into code the port does not have.
pub trait ContactSource {
    /// `0x00432740`: the object of a guid, if there is one.
    fn object(&mut self, guid: u32) -> Option<ContactObject>;
    /// `0x005FD210`: the key of one side.
    fn key(&mut self, object: Option<ContactObject>, guid: u32, part: (u32, u16), word: u32) -> u32;
    /// The row and column counts of the table, `[0x017BBD30]` and `[0x017BBD34]`.
    fn table_counts(&self) -> (u32, u32);
    /// `0x00632360`: the table's float for a pair of keys.
    fn table_value(&mut self, row_key: u32, column_key: u32) -> f32;
    /// `0x005FCD80`: whether the pair is not yet in the translator's set at `+0x8BC`.
    fn first_contact(&mut self, a: u32, b: u32) -> bool;
    /// `0x005FD360`: start the cue of the two keys; 0 when none starts.
    fn start(&mut self, key_a: u32, key_b: u32, above_zero: bool) -> u32;
}

impl HitSoundList {
    /// `FUN_005FCF80`: sound one record naming two objects, the translator's arm on the queue it pops through `0x00520730`
    /// (`0x005FDA10`). The sum of the two objects' floats (0.0 for one that is not there)
    /// must be above the list's tracked minimum. A pair with an object of kind 1 (`0x005FD440`) sounds only on its first contact.
    /// The cue the two keys start is posted to the list as `{a, cue, 1 - 5 / (f38 + 5), sum}`. `at` is the port's [`SlotEntry::at`].
    ///
    /// `self` is the message block's `+0x10` list, not the `+0x4C` one the runtime holds as `hit_sounds` (the hit ring's posts,
    /// `0x005FCF61`); `0x005FD920` zeroes both. A caller keeps a separate [`HitSoundList`] for it.
    pub fn contact(&mut self, record: &ContactRecord, at: [f32; 3], source: &mut dyn ContactSource) {
        let a = source.object(record.a);
        let b = source.object(record.b);
        let force_a = a.map_or(0.0, |o| o.force);
        let force_b = b.map_or(0.0, |o| o.force);
        let sum = force_b + force_a;
        // `comiss; jbe`: an unordered sum leaves too.
        if sum.partial_cmp(&self.min) != Some(std::cmp::Ordering::Greater) {
            return;
        }
        let key_a = source.key(a, record.a, record.part_a, record.word_a);
        let key_b = source.key(b, record.b, record.part_b, record.word_b);
        let (rows, columns) = source.table_counts();
        let value = if columns != 0 && rows != 0 { source.table_value(record.row_key, record.column_key) } else { 0.0 };
        let kind_1 = |o: Option<ContactObject>| o.is_some_and(|o| o.kind == 1);
        if (kind_1(a) || kind_1(b)) && !source.first_contact(record.a, record.b) {
            return;
        }
        let cue = source.start(key_a, key_b, value > 0.0);
        if cue != 0 {
            let first = CONTACT_ONE - CONTACT_OFFSET / (record.f38 + CONTACT_OFFSET);
            self.post(SlotEntry { guid: record.a, word: cue, first, second: sum, at });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> ParticleMatrix {
        // rows A, B; columns A, B; the triangle: [A][A]=1, [B][A]=2, [B][B]=3, [A][B]=0
        let mut body = Vec::new();
        for w in [0xAAu32, 0xBB, 0xAA, 0xBB, 1, 0, 0, 0, 2, 0, 3, 0] {
            body.extend_from_slice(&w.to_le_bytes());
        }
        ParticleMatrix::parse(2, 2, &body).unwrap_or_else(|e| panic!("{e}"))
    }

    /// The pair is taken in the order asked, else the other: the one triangle answers both ways.
    #[test]
    fn the_pair_matches_in_either_order() {
        let t = table();
        assert_eq!(pair_cue(&t, 0xBB, 0xAA), 2);
        assert_eq!(pair_cue(&t, 0xAA, 0xBB), 2, "[A][B] is 0: the other order");
        assert_eq!(pair_cue(&t, 0xBB, 0xBB), 3);
    }

    /// The list takes 3; a fourth post replaces entry 0 when its second float is above the tracked minimum (0.0 after the reset), and
    /// not otherwise; a negative second float lowers the minimum, and the entry holding it is the one replaced.
    #[test]
    fn the_list_keeps_three_and_the_fourth_replaces_the_tracked_entry() {
        let mut l = HitSoundList::default();
        let e = |g, s| SlotEntry { guid: g, word: 0, first: 1.0, second: s, at: [0.0; 3] };
        for (g, s) in [(1, 5.0), (2, 3.0), (3, 9.0)] {
            l.post(e(g, s));
        }
        l.post(e(4, 0.0));
        assert_eq!(l.entries().iter().map(|x| x.guid).collect::<Vec<_>>(), [1, 2, 3], "equal to the minimum 0.0: dropped");
        l.post(e(5, 4.0));
        assert_eq!(l.entries().iter().map(|x| x.guid).collect::<Vec<_>>(), [5, 2, 3], "replaces entry 0, though 3.0 is smaller");
        l.post(e(6, 1.0));
        assert_eq!(l.entries().iter().map(|x| x.guid).collect::<Vec<_>>(), [6, 2, 3], "the minimum is still 0.0: entry 0 again");
        l.reset();
        assert!(l.entries().is_empty());
        for (g, s) in [(1, 5.0), (2, -1.0), (3, 9.0)] {
            l.post(e(g, s));
        }
        l.post(e(4, 2.0));
        assert_eq!(l.entries().iter().map(|x| x.guid).collect::<Vec<_>>(), [1, 4, 3], "a negative post is the tracked minimum, entry 1");
    }
}

/// The exe's bytes of `FUN_005FF9A0` (`HitSoundList::post`) against `HitSoundList::post`, from `tests/fn_vectors/005ff9a0.yaml`.
/// In this file because the list's state is private: the vectors set its count, entries, minimum and index directly.
#[cfg(test)]
mod fn_vectors {
    use super::{HitSoundList, SlotEntry};
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    #[test]
    fn fn_005ff9a0_post() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/005ff9a0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x005ff9a0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), 446);
        for c in &v.cases {
            let this = &c.inputs[0];
            let count = word(this, 0) as usize;
            assert!(count <= 3, "case {}: the list holds 3 entries, the row says {count}", c.index);
            let entries = (0..count)
                .map(|i| SlotEntry {
                    guid: word(this, 4 + 16 * i),
                    word: word(this, 8 + 16 * i),
                    first: f32::from_bits(word(this, 12 + 16 * i)),
                    second: f32::from_bits(word(this, 16 + 16 * i)),
                    at: [0.0; 3],
                })
                .collect();
            let mut l = HitSoundList { entries, min: f32::from_bits(word(this, 0x34)), min_index: word(this, 0x38) as usize };
            l.post(SlotEntry {
                guid: word(&c.inputs[1], 0),
                word: word(&c.inputs[2], 0),
                first: f32::from_bits(word(&c.inputs[3], 0)),
                second: f32::from_bits(word(&c.inputs[4], 0)),
                at: [0.0; 3],
            });
            let mut want = this.clone();
            want[0..4].copy_from_slice(&(l.entries.len() as u32).to_le_bytes());
            for (i, s) in l.entries.iter().enumerate() {
                let o = 4 + 16 * i;
                want[o..o + 4].copy_from_slice(&s.guid.to_le_bytes());
                want[o + 4..o + 8].copy_from_slice(&s.word.to_le_bytes());
                want[o + 8..o + 12].copy_from_slice(&s.first.to_bits().to_le_bytes());
                want[o + 12..o + 16].copy_from_slice(&s.second.to_bits().to_le_bytes());
            }
            want[0x34..0x38].copy_from_slice(&l.min.to_bits().to_le_bytes());
            want[0x38..0x3C].copy_from_slice(&(l.min_index as u32).to_le_bytes());
            assert_eq!(c.outputs[0], want, "case {}", c.index);
        }
    }
}

/// The exe's bytes of `FUN_005FCF80` against [`HitSoundList::contact`], from `tests/fn_vectors/005fcf80*.yaml`. The exe's calls
/// into code the port lacks are recording stubs; the source here answers as they did and notes each call, and the calls (their
/// order and the words the function chose) and the translator block's list are compared. `0x005FD440` and `0x005FF9A0` ran as the
/// exe's code.
#[cfg(test)]
mod fn_vectors_w_sound {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// Where the specs put the two objects.
    const OBJECT_A: u32 = 0x0122_D000;
    const OBJECT_B: u32 = 0x0122_D100;
    const KEY_A: u32 = 0x4B45_5941;
    const KEY_B: u32 = 0x4B45_5942;
    const CUE: u32 = 0x4355_4531;

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    fn half(b: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([b[at], b[at + 1]])
    }

    #[derive(Debug, PartialEq)]
    enum Call {
        Lookup(u32),
        Key { object: u32, guid: u32, low: u32, high: u16, word: u32 },
        Table { row: u32, column: u32 },
        Filter(u32, u32),
        Start { a: u32, b: u32, above_zero: bool },
    }

    struct Stubbed {
        guids: (u32, u32),
        a: Option<ContactObject>,
        b: Option<ContactObject>,
        counts: (u32, u32),
        value: f32,
        first: bool,
        cue: u32,
        lookups: usize,
        keys: usize,
        calls: Vec<Call>,
    }

    impl ContactSource for Stubbed {
        fn object(&mut self, guid: u32) -> Option<ContactObject> {
            self.calls.push(Call::Lookup(guid));
            self.lookups += 1;
            if self.lookups == 1 {
                self.a
            } else {
                self.b
            }
        }
        fn key(&mut self, object: Option<ContactObject>, guid: u32, part: (u32, u16), word: u32) -> u32 {
            self.keys += 1;
            let (address, key) = if self.keys == 1 { (OBJECT_A, KEY_A) } else { (OBJECT_B, KEY_B) };
            assert_eq!(guid, if self.keys == 1 { self.guids.0 } else { self.guids.1 });
            self.calls.push(Call::Key { object: object.map_or(0, |_| address), guid, low: part.0, high: part.1, word });
            key
        }
        fn table_counts(&self) -> (u32, u32) {
            self.counts
        }
        fn table_value(&mut self, row_key: u32, column_key: u32) -> f32 {
            self.calls.push(Call::Table { row: row_key, column: column_key });
            self.value
        }
        fn first_contact(&mut self, a: u32, b: u32) -> bool {
            self.calls.push(Call::Filter(a, b));
            self.first
        }
        fn start(&mut self, key_a: u32, key_b: u32, above_zero: bool) -> u32 {
            self.calls.push(Call::Start { a: key_a, b: key_b, above_zero });
            self.cue
        }
    }

    /// The stubs' record: `u32 count`, then per call the stub's index, the return address and its argument words.
    fn exe_calls(out: &[u8]) -> Vec<Call> {
        let mut at = 4;
        let count = word(out, 0);
        // One record makes at most two lookups, two keys, the table, the filter and the start.
        assert!(count <= 7, "a row of at most 7 calls says {count}");
        (0..count)
            .map(|_| {
                let stub = word(out, at);
                let args = [1, 6, 2, 3, 4][stub as usize];
                let w: Vec<u32> = (0..args).map(|i| word(out, at + 8 + 4 * i)).collect();
                at += 8 + 4 * args;
                match stub {
                    0 => Call::Lookup(w[0]),
                    // w[1] is the translator's argument, passed through; the high half of the u16 is stack residue
                    1 => Call::Key { object: w[0], guid: w[2], low: w[3], high: w[4] as u16, word: w[5] },
                    2 => Call::Table { row: w[0], column: w[1] },
                    3 => Call::Filter(w[1], w[2]),
                    // the flag is a byte in a word of residue
                    _ => Call::Start { a: w[1], b: w[2], above_zero: w[3] & 0xFF != 0 },
                }
            })
            .collect()
    }

    /// The translator block's list: count `+0x10`, three entries from `+0x14`, minimum `+0x44`, index `+0x48`.
    fn list_of(block: &[u8]) -> HitSoundList {
        let entries = (0..word(block, 0x10) as usize)
            .take(3)
            .map(|i| {
                let o = 0x14 + 16 * i;
                SlotEntry { guid: word(block, o), word: word(block, o + 4), first: f32::from_bits(word(block, o + 8)), second: f32::from_bits(word(block, o + 12)), at: [0.0; 3] }
            })
            .collect();
        HitSoundList { entries, min: f32::from_bits(word(block, 0x44)), min_index: word(block, 0x48) as usize }
    }

    fn block_of(mut block: Vec<u8>, list: &HitSoundList) -> Vec<u8> {
        block[0x10..0x14].copy_from_slice(&(list.entries.len() as u32).to_le_bytes());
        for (i, s) in list.entries.iter().enumerate() {
            for (j, w) in [s.guid, s.word, s.first.to_bits(), s.second.to_bits()].iter().enumerate() {
                let o = 0x14 + 16 * i + 4 * j;
                block[o..o + 4].copy_from_slice(&w.to_le_bytes());
            }
        }
        block[0x44..0x48].copy_from_slice(&list.min.to_bits().to_le_bytes());
        block[0x48..0x4C].copy_from_slice(&(list.min_index as u32).to_le_bytes());
        block
    }

    /// One vectors file. `a` and `b` say which objects its lookup stub finds, `first` and `cue` what its filter and start stubs
    /// answer. The objects are the inputs after the block, then the vtable (when there is an object), the table's float, the row
    /// and column counts and the block. Returns the number of rows that posted.
    fn run(text: &str, name: &str, cases: usize, a: bool, b: bool, first: bool, cue: u32) -> usize {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x005fcf80"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.header("name"), Some(name), "vectors file is for another spec");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), cases, "{name}");
        let mut posted = 0;
        for c in &v.cases {
            let rec = c.inputs[1].as_slice();
            let n = c.inputs.len();
            let object = |i: usize| ContactObject { kind: word(&c.inputs[i], 4), force: f32::from_bits(word(&c.inputs[i], 8)) };
            let record = ContactRecord {
                a: word(rec, 0x04),
                b: word(rec, 0x08),
                word_a: word(rec, 0x0C),
                word_b: word(rec, 0x10),
                part_a: (word(rec, 0x14), half(rec, 0x18)),
                part_b: (word(rec, 0x1A), half(rec, 0x1E)),
                f38: f32::from_bits(word(rec, 0x38)),
                column_key: word(rec, 0x3C),
                row_key: word(rec, 0x40),
            };
            let block = c.inputs[n - 1].clone();
            let mut source = Stubbed {
                guids: (record.a, record.b),
                a: a.then(|| object(3)),
                b: b.then(|| object(if a { 4 } else { 3 })),
                counts: (word(&c.inputs[n - 3], 0), word(&c.inputs[n - 2], 0)),
                value: f32::from_bits(word(&c.inputs[n - 4], 0)),
                first,
                cue,
                lookups: 0,
                keys: 0,
                calls: Vec::new(),
            };
            let mut list = list_of(&block);
            let before = list.clone();
            list.contact(&record, [0.0; 3], &mut source);
            assert_eq!(source.calls, exe_calls(&c.outputs[0]), "{name} case {}: the calls", c.index);
            assert_eq!(c.outputs[1], block_of(block, &list), "{name} case {}: the list", c.index);
            posted += usize::from(list != before);
        }
        posted
    }

    #[test]
    fn fn_005fcf80_contact() {
        let posted = run(include_str!("../tests/fn_vectors/005fcf80.vec"), "fn_005fcf80_both", 83, true, true, true, CUE);
        assert!(posted >= 20, "rows that changed the list: {posted}");
    }

    #[test]
    fn fn_005fcf80_filtered_contact() {
        assert_eq!(run(include_str!("../tests/fn_vectors/005fcf80_filtered.vec"), "fn_005fcf80_filtered", 5, true, true, false, CUE), 2);
    }

    #[test]
    fn fn_005fcf80_silent_contact() {
        assert_eq!(run(include_str!("../tests/fn_vectors/005fcf80_silent.vec"), "fn_005fcf80_silent", 2, true, true, true, 0), 0);
    }

    #[test]
    fn fn_005fcf80_no_a_contact() {
        assert_eq!(run(include_str!("../tests/fn_vectors/005fcf80_no_a.vec"), "fn_005fcf80_no_a", 3, false, true, true, CUE), 2);
    }

    #[test]
    fn fn_005fcf80_no_b_contact() {
        assert_eq!(run(include_str!("../tests/fn_vectors/005fcf80_no_b.vec"), "fn_005fcf80_no_b", 3, true, false, true, CUE), 2);
    }

    #[test]
    fn fn_005fcf80_none_contact() {
        assert_eq!(run(include_str!("../tests/fn_vectors/005fcf80_none.vec"), "fn_005fcf80_none", 2, false, false, true, CUE), 1);
    }
}
