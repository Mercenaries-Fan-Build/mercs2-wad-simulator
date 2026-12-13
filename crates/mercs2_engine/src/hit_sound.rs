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

/// One entry of the translator's 3-slot list (`0x5FF9A0`): `{key, key2, float, float}`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlotEntry {
    pub guid: u32,
    pub word: u32,
    pub first: f32,
    pub second: f32,
}

/// The translator's 3-slot list at `translator + 0x4C` (`0x5FF9A0`): fewer than 3 entries, the post is appended; with 3, a post whose
/// second float exceeds the smallest replaces the entry holding it. The smallest is tracked at `+0x34` / `+0x38` (its reset is not
/// read: here it starts above any float).
#[derive(Clone, Debug, PartialEq)]
pub struct HitSoundList {
    entries: Vec<SlotEntry>,
}

impl Default for HitSoundList {
    fn default() -> Self {
        HitSoundList { entries: Vec::new() }
    }
}

impl HitSoundList {
    pub fn post(&mut self, e: SlotEntry) {
        if self.entries.len() < 3 {
            self.entries.push(e);
            return;
        }
        let (idx, min) = self.entries.iter().enumerate().fold((0, f32::MAX), |(i, m), (k, x)| if x.second < m { (k, x.second) } else { (i, m) });
        if e.second > min {
            self.entries[idx] = e;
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
            list.post(SlotEntry { guid: m.round, word: cell[3], first: GUARD_FLOATS.0, second: GUARD_FLOATS.1 });
            return Outcome::Guarded(cell[3]);
        }
    }
    let force_value = modifier.cell(m.surface_key, m.damage_key).unwrap_or(0.0);
    let force = force_value > 0.0;
    let cue = pair_cue(table, round_key, object_key);
    if cue != 0 {
        list.post(SlotEntry { guid: m.hit, word: cue, first: 1.0, second: force_value });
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

    /// The list takes 3, then replaces its smallest second float with a larger one only.
    #[test]
    fn the_list_keeps_three_and_replaces_its_smallest() {
        let mut l = HitSoundList::default();
        let e = |g, s| SlotEntry { guid: g, word: 0, first: 1.0, second: s };
        for (g, s) in [(1, 5.0), (2, 3.0), (3, 9.0)] {
            l.post(e(g, s));
        }
        l.post(e(4, 2.0));
        assert_eq!(l.entries().iter().map(|x| x.guid).collect::<Vec<_>>(), [1, 2, 3], "smaller than all: dropped");
        l.post(e(5, 4.0));
        assert_eq!(l.entries().iter().map(|x| x.guid).collect::<Vec<_>>(), [1, 5, 3], "replaces the entry with 3.0");
    }
}
