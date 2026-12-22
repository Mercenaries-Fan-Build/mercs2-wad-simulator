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
