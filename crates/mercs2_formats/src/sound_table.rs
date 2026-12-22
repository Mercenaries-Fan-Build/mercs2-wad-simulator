//! The retail sound-effect cue lookup (`0x028CC000`): a `SoundEffect` key, an action hash and a
//! third key give the cue hash that plays.
//!
//! ```text
//! (word0, action, third) ── key of 3 cells ──▶ per table, in order:
//!     pick a row (the table query, `FUN_0067CF20`, shared with [`crate::anim_select`])
//!     score that one row (`0x00608520`: +1 / 0 / −3 per cell, see [`score`])
//!     keep the best score over both tables (a later table wins only on a strictly greater score)
//! ──▶ the best row's cell 3, the cue hash; `None` where retail returns 0
//! ```
//!
//! The tables are the two `animationtable` assets `Sounds` (`0x9CD06F1D`) and `SoundsAppendix`
//! (`0x5EA3291E`). The bytes at `0x00B986D0` hold exactly those two name hashes (PROVEN), and the
//! loader indexes these two tables with columns `2`, filter `1`, no wildcard (the doc's §3a,
//! `docs/modernization/human_animation_selection.md`; INFERRED from that doc). The lookup scans
//! the two tables the caller passes; that they are the tables the scripts load (`Pg.LoadAsset`) is
//! INFERRED.
//!
//! The caller's table array is `[Sounds, SoundsAppendix]`, and a table that is not loaded is `None`:
//! the lookup skips it. The exe's per-table test on `u16 +0x14` (`2` or `4` to continue) is read as
//! this "loaded" state (INFERRED; the field's meaning is not established).
//!
//! Sources: `docs/reverse_engineer/audio_code_map.md` §11.11 (the `SoundEffect` payload);
//! the disassembly of `0x028CC000` in `handoff/parity/ws-audio1/n6_lookup.txt`.

use crate::anim_select::{pick, AnimTable, Indexing};

/// The index of the two sound tables (`0x00B986D0`): column `1`, the action, must equal the key's.
/// The filter admits the key's or the defaults row's value in column 1, which with no wildcard
/// leaves the key's alone (the table query's posting lists, `FUN_0067CBC0`).
const SOUND_INDEXING: Indexing = Indexing { columns: 2, wildcard: false, filter: Some(1) };

/// Cells in the lookup key and the cells the scorer reads (`push 3` to `FUN_0067CF20`; `0x608520`
/// reads the row's first three cells).
const KEY_CELLS: usize = 3;

/// The row cell the cue hash is read from: `[[row+4]+0xC]`, the fourth cell (`0x028CC0AA`).
const CUE_CELL: usize = 3;

/// The third key of a weapon's shots (`0x00B98720`): the table's `Param` values for six takes, of which
/// the weapon's sound handler draws one per weapon (`0x005FF7C0`).
pub const SHOT_VARIANTS: [u32; 6] = [0x6333_F2BC, 0x3D31_7853, 0x5B2F_68F6, 0x6540_C1D5, 0x3B3E_4120, 0xE53B_7B27];

/// The two sound tables, in the order the lookup scans them.
#[derive(Debug)]
pub struct SoundTables {
    /// `[Sounds, SoundsAppendix]`; `None` is a table that is not loaded.
    tables: [Option<AnimTable>; 2],
}

impl SoundTables {
    /// Parse the two `animationtable` containers. An error when either does not parse or has no
    /// cue cell (a table narrower than [`CUE_CELL`] + 1 columns).
    pub fn from_containers(sounds: Option<&[u8]>, appendix: Option<&[u8]>) -> Result<SoundTables, String> {
        let parse = |name: &str, cont: Option<&[u8]>| -> Result<Option<AnimTable>, String> {
            let Some(cont) = cont else {
                return Ok(None);
            };
            let t = AnimTable::parse(cont).map_err(|e| format!("{name}: {e}"))?;
            if t.cols().len() <= CUE_CELL {
                return Err(format!("{name}: {} columns; the lookup reads cell {CUE_CELL}", t.cols().len()));
            }
            Ok(Some(t))
        };
        Ok(SoundTables { tables: [parse("Sounds", sounds)?, parse("SoundsAppendix", appendix)?] })
    }

    /// The cue of `(word0, action, third)`: `Some(cue)` for the best-scoring row's cell 3, or `None`
    /// where retail returns 0 — no table has a row for the key, or no row scores above 0.
    pub fn cue(&self, word0: u32, action: u32, third: u32) -> Option<u32> {
        let key = [word0, action, third];
        // Retail keeps one cue per table that has a row (its result cache, `[esp+0x18]`), the best
        // score so far (`[esp+0x10]`, starts at 0) and the index of its cue (`[esp+0x14]`, starts at 2).
        // A row only wins with a score strictly above the best, so a score of 0 or less never wins.
        let mut cues: Vec<u32> = Vec::with_capacity(2);
        let mut best_score = 0i32;
        let mut best = 2usize;
        for t in self.tables.iter().flatten() {
            let Some(row) = pick(t, &key, SOUND_INDEXING) else {
                continue;
            };
            let s = score(row, &key, t.defaults());
            if s > best_score {
                best_score = s;
                best = cues.len();
            }
            cues.push(row[CUE_CELL]);
        }
        // Retail returns `cache[best]` only when `best` is below the count of cached cues (the
        // compare at `0x028CC10A`–`0x028CC162`, read as INFERRED); otherwise 0.
        cues.get(best).copied()
    }
}

/// `0x00608520`: a row's score against the key over the first [`KEY_CELLS`] cells. +1 where the
/// cell equals the key's, 0 where it equals the defaults row's (table `+0x2C`), −3 where neither.
/// This is not the table query's 2/1/0 score: it rescores the one row the query picked.
fn score(row: &[u32], key: &[u32; KEY_CELLS], defaults: &[u32]) -> i32 {
    (0..KEY_CELLS)
        .map(|c| {
            if row[c] == key[c] {
                1
            } else if row[c] == defaults[c] {
                0
            } else {
                -3
            }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shipped none value: the tables' defaults row holds it in the third key column.
    const NONE: u32 = 0x27DE_7135;

    fn p32(b: &mut Vec<u8>, v: u32) {
        b.extend_from_slice(&v.to_le_bytes());
    }

    /// One UCFX `animationtable` container (`INFO → TYPE → VALU`, no `ASTO`): `rows[0]` is the defaults
    /// row, the data rows follow.
    fn synth(cols: &[&str], rows: &[&[u32]]) -> Vec<u8> {
        let mut info = Vec::new();
        info.extend_from_slice(&(cols.len() as u16).to_le_bytes()); // keyDims
        info.extend_from_slice(&(cols.len() as u16).to_le_bytes()); // totalDims
        info.extend_from_slice(&(rows.len() as u16).to_le_bytes()); // count
        let mut typ = Vec::new();
        for name in cols {
            typ.extend_from_slice(name.as_bytes());
            typ.push(0);
            typ.extend_from_slice(&0u16.to_le_bytes());
        }
        let mut valu = Vec::new();
        for row in rows {
            assert_eq!(row.len(), cols.len());
            for &v in *row {
                p32(&mut valu, v);
            }
        }
        let bodies: [(&[u8; 4], &Vec<u8>); 3] = [(b"INFO", &info), (b"TYPE", &typ), (b"VALU", &valu)];
        let data_area = 20 + bodies.len() * 20;
        let mut cont = Vec::new();
        cont.extend_from_slice(b"UCFX");
        p32(&mut cont, data_area as u32);
        p32(&mut cont, 0);
        p32(&mut cont, 0);
        p32(&mut cont, bodies.len() as u32);
        let mut off = 0u32;
        for (tag, body) in &bodies {
            cont.extend_from_slice(*tag);
            p32(&mut cont, off);
            p32(&mut cont, body.len() as u32);
            cont.extend_from_slice(&[0u8; 8]);
            off += body.len() as u32;
        }
        for (_, body) in &bodies {
            cont.extend_from_slice(body);
        }
        cont
    }

    const COLS: [&str; 4] = ["SoundEffect", "Action", "Third", "Cue"];
    /// The defaults row: no word0, no action, the none value, no cue.
    const DEFAULTS: [u32; 4] = [0, 0, NONE, 0];

    fn table(rows: &[[u32; 4]]) -> Vec<u8> {
        let mut all: Vec<&[u32]> = vec![DEFAULTS.as_slice()];
        all.extend(rows.iter().map(|r| r.as_slice()));
        synth(&COLS, &all)
    }

    #[test]
    fn an_exact_match_beats_a_wildcard_row() {
        // The wildcard row comes first in table order; the exact row still wins the query (2/1/0:
        // 6 against 5) and then the cue score (3 against 2). Its cue is cell 3.
        let wild = [0, 5, NONE, 0xCC2];
        let exact = [0x11, 5, NONE, 0xCC1];
        let t = SoundTables::from_containers(Some(&table(&[wild, exact])), None).unwrap();
        assert_eq!(t.cue(0x11, 5, NONE), Some(0xCC1));
        // The wildcard row alone is a match too: word0 falls to the defaults row's 0.
        let t = SoundTables::from_containers(Some(&table(&[wild])), None).unwrap();
        assert_eq!(t.cue(0x11, 5, NONE), Some(0xCC2));
    }

    #[test]
    fn the_appendix_wins_only_on_a_strictly_better_score() {
        let exact = [0x11, 5, NONE, 0xA];
        let wildcard_word0 = [0, 5, NONE, 0xA];
        let appendix_exact = [0x11, 5, NONE, 0xB];
        let appendix_wild = [0, 5, NONE, 0xB];
        // Equal scores (3 and 3): Sounds keeps the cue.
        let t = SoundTables::from_containers(Some(&table(&[exact])), Some(&table(&[appendix_exact]))).unwrap();
        assert_eq!(t.cue(0x11, 5, NONE), Some(0xA));
        // Sounds scores 2, the appendix scores 3: the appendix wins.
        let t = SoundTables::from_containers(Some(&table(&[wildcard_word0])), Some(&table(&[appendix_exact]))).unwrap();
        assert_eq!(t.cue(0x11, 5, NONE), Some(0xB));
        // Equal scores of 2 (both wildcard on word0): Sounds keeps the cue.
        let t = SoundTables::from_containers(Some(&table(&[wildcard_word0])), Some(&table(&[appendix_wild]))).unwrap();
        assert_eq!(t.cue(0x11, 5, NONE), Some(0xA));
        // The appendix alone answers when Sounds has no row for the action.
        let t = SoundTables::from_containers(Some(&table(&[[0x11, 6, NONE, 0xD]])), Some(&table(&[appendix_exact]))).unwrap();
        assert_eq!(t.cue(0x11, 5, NONE), Some(0xB));
    }

    #[test]
    fn no_row_or_no_positive_score_gives_none() {
        // No row has the action: the query finds nothing in either table.
        let t = SoundTables::from_containers(Some(&table(&[[0x11, 6, NONE, 0xD]])), None).unwrap();
        assert_eq!(t.cue(0x11, 5, NONE), None);
        // A row for the action whose word0 is neither the key's nor the defaults': −3 + 1 + 1 = −1.
        // It is the only row, and −1 is not above the best score of 0, so retail returns 0.
        let t = SoundTables::from_containers(Some(&table(&[[0x22, 5, NONE, 0xE]])), None).unwrap();
        assert_eq!(t.cue(0x11, 5, NONE), None);
        // No table at all.
        let t = SoundTables::from_containers(None, None).unwrap();
        assert_eq!(t.cue(0x11, 5, NONE), None);
    }

    #[test]
    fn a_table_without_a_cue_cell_is_refused() {
        let rows: [&[u32]; 2] = [&[0, 0, NONE], &[1, 2, NONE]];
        let narrow = synth(&["SoundEffect", "Action", "Third"], &rows);
        assert!(SoundTables::from_containers(Some(&narrow), None).is_err());
    }
}

/// `0x00608520` against the exe's own bytes: the vectors in `tests/fn_vectors/00608520.vec`, read by the harness
/// (`mercs2_probe fn-vectors`) from the spec beside them. Private item, so the test lives here.
#[cfg(test)]
mod fn_vectors {
    use super::score;
    use crate::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The harness's buffer placement: argument buffer k sits at the k-th address, from `0x0E000100`, with
    /// `next = (next + size + 0x100 + 0xF) & !0xF` (mercs2_probe `fn_vectors.rs`). A pointer field must hold one of these.
    fn harness_addresses(sizes: &[u32]) -> Vec<u32> {
        let mut next = 0x0E00_0000 + 0x100;
        sizes
            .iter()
            .map(|&size| {
                let at = next;
                next = (next + size + 0x100 + 0xF) & !0xF;
                at
            })
            .collect()
    }

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    #[test]
    fn fn_00608520_score() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/00608520.vec")).expect("the 00608520 vectors parse");
        assert_eq!(v.header("function"), Some("0x00608520"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        // Argument slots: this, s0, s1 (the key and defaults structs), then the three heap buffers they point to.
        let addrs = harness_addresses(&[0x10; 6]);
        assert!(!v.cases.is_empty(), "the vectors hold cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}: the exe did not return", c.index);
            assert_eq!(c.inputs.len(), 6, "case {}: argument slots", c.index);
            // this+4 is the row, s0+4 the key, s1+4 the defaults row.
            assert_eq!(word(&c.inputs[0], 4), addrs[3], "case {}: this+4 is the row buffer", c.index);
            assert_eq!(word(&c.inputs[1], 4), addrs[4], "case {}: s0+4 is the key buffer", c.index);
            assert_eq!(word(&c.inputs[2], 4), addrs[5], "case {}: s1+4 is the defaults buffer", c.index);
            let row: Vec<u32> = (0..3).map(|k| word(&c.inputs[3], 4 * k)).collect();
            let key = [word(&c.inputs[4], 0), word(&c.inputs[4], 4), word(&c.inputs[4], 8)];
            let defaults: Vec<u32> = (0..3).map(|k| word(&c.inputs[5], 4 * k)).collect();
            let got = score(&row, &key, &defaults);
            assert_eq!(
                got as u32,
                c.output_u32(0),
                "case {}: exe {:#x} port {got}",
                c.index,
                c.output_u32(0)
            );
        }
    }
}
