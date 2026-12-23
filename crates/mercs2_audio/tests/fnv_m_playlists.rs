//! The playlist functions of the source music and the activation of a `MusicSource` object against the exe's own
//! bytes: each test reads the vectors file that `mercs2_probe fn-vectors` wrote for its spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`) and feeds the same inputs to the port's own item.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and the image above, and that every row returned.
    pub fn load(text: &str, function: &str, rows: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), rows, "rows");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN as the harness hands it back after `FLD` / `FSTP` and as a real x87 quiets it at the load: on a
    /// row whose float input is a signalling NaN, the top mantissa bit of a NaN output is set on both sides.
    pub fn quieted(bits: u32) -> u32 {
        if f32::from_bits(bits).is_nan() { bits | 0x0040_0000 } else { bits }
    }

    pub fn signalling(bits: u32) -> bool {
        f32::from_bits(bits).is_nan() && bits & 0x0040_0000 == 0
    }
}

use mercs2_audio::music::{Playlist, SourceEntry, SourceMusicBlock, PLAYLIST_CUES, SOURCE_PLAYLISTS, SOURCE_QUEUE_LEN};
use support::{load, quieted, signalling, word};

/// The block as the specs of the playlist functions place it, and the address of its first playlist record.
const BLOCK: u32 = 0x0118_0000;
const RECORDS: u32 = BLOCK + 0xA4;
/// Bytes of the 24 playlist records.
const TABLE: usize = SOURCE_PLAYLISTS * 0x30;

/// A block whose playlists are those of `table`.
fn block_of(table: &[u8]) -> SourceMusicBlock {
    assert_eq!(table.len(), TABLE, "the playlist records");
    let mut b = SourceMusicBlock::initial();
    b.playlists = std::array::from_fn(|i| {
        let r = &table[i * 0x30..(i + 1) * 0x30];
        Playlist {
            hash: word(r, 0),
            cues: std::array::from_fn(|n| word(r, 4 + 4 * n)),
            count: word(r, 0x24) as i32,
            delay: f32::from_bits(word(r, 0x28)),
            current: word(r, 0x2C),
        }
    });
    b
}

/// The port's playlists as the block holds them.
fn table_of(b: &SourceMusicBlock) -> Vec<u8> {
    let mut out = Vec::with_capacity(TABLE);
    for p in &b.playlists {
        for w in std::iter::once(p.hash).chain(p.cues).chain([p.count as u32, p.delay.to_bits(), p.current]) {
            out.extend_from_slice(&w.to_le_bytes());
        }
    }
    out
}

/// What the exe leaves in `eax`: the record's address, or the loop counter 24.
fn eax_of(slot: Option<usize>) -> u32 {
    slot.map_or(SOURCE_PLAYLISTS as u32, |i| RECORDS + 0x30 * i as u32)
}

/// The captured block: the records, after `+0xA4` bytes no function here writes.
fn records_of(captured: &[u8]) -> &[u8] {
    assert_eq!(captured.len(), 0xA4 + TABLE, "the whole block");
    assert!(captured[..0xA4].iter().all(|&b| b == 0), "the words before the playlists are not written");
    &captured[0xA4..]
}

/// `0x00600620` against `SourceMusicBlock::add_playlist`: `eax` and all 24 records.
#[test]
fn fn_00600620_add_playlist() {
    let v = load(include_str!("fn_vectors/00600620.vec"), "0x00600620", 88);
    let (mut added, mut full) = (0, 0);
    for c in &v.cases {
        let mut b = block_of(&c.inputs[3]);
        let got = b.add_playlist(c.input_u32(1), f32::from_bits(c.input_u32(2)));
        assert_eq!(c.output_u32(0), eax_of(got), "case {}: eax", c.index);
        assert_eq!(records_of(&c.outputs[1]), table_of(&b), "case {}: records", c.index);
        match got {
            Some(_) => added += 1,
            None => full += 1,
        }
    }
    assert!(added > 0 && full > 0, "{added} {full}");
}

/// `0x00600660` against `SourceMusicBlock::remove_playlist`: `eax` and all 24 records.
#[test]
fn fn_00600660_remove_playlist() {
    let v = load(include_str!("fn_vectors/00600660.vec"), "0x00600660", 86);
    let (mut removed, mut missed) = (0, 0);
    for c in &v.cases {
        let mut b = block_of(&c.inputs[2]);
        let got = b.remove_playlist(c.input_u32(1));
        assert_eq!(c.output_u32(0), eax_of(got), "case {}: eax", c.index);
        assert_eq!(records_of(&c.outputs[1]), table_of(&b), "case {}: records", c.index);
        match got {
            Some(_) => removed += 1,
            None => missed += 1,
        }
    }
    assert!(removed > 0 && missed > 0, "{removed} {missed}");
}

/// `0x006006A0` against `SourceMusicBlock::add_cue`, on the rows whose matched record counts 0 to 7 cues or matches no
/// record: `eax` and all 24 records. On the rows with another count the two differ, and each side is asserted: the exe
/// writes the cue at `+4 + 4·count` and adds 1 to the count word as that write left it; the port writes nothing and
/// answers `None`.
#[test]
fn fn_006006a0_add_cue_counts_in_range_the_others_refused() {
    let v = load(include_str!("fn_vectors/006006a0.vec"), "0x006006a0", 114);
    let (mut added, mut missed, mut refused) = (0, 0, 0);
    for c in &v.cases {
        let table = &c.inputs[3];
        let (hash, cue) = (c.input_u32(1), c.input_u32(2));
        let before = block_of(table);
        let mut b = before.clone();
        let got = b.add_cue(hash, cue);
        let exe = records_of(&c.outputs[1]);
        match before.playlists.iter().position(|p| p.hash == hash) {
            Some(i) if !(0..PLAYLIST_CUES as i32).contains(&before.playlists[i].count) => {
                let count = before.playlists[i].count;
                assert!((-1..=9).contains(&count), "case {}: a count of {count}", c.index);
                assert_eq!(got, None, "case {}: refused", c.index);
                assert_eq!(table_of(&b), *table, "case {}: the port writes nothing", c.index);
                let mut want = table.clone();
                let at = i * 0x30 + (4 + 4 * count) as usize;
                want[at..at + 4].copy_from_slice(&cue.to_le_bytes());
                let total = i * 0x30 + 0x24;
                let bumped = word(&want, total).wrapping_add(1);
                want[total..total + 4].copy_from_slice(&bumped.to_le_bytes());
                assert_eq!(exe, want, "case {}: the exe writes past the cue words", c.index);
                assert_eq!(c.output_u32(0), eax_of(Some(i)), "case {}: eax", c.index);
                refused += 1;
            }
            found => {
                assert_eq!(got, found, "case {}", c.index);
                assert_eq!(c.output_u32(0), eax_of(got), "case {}: eax", c.index);
                assert_eq!(exe, table_of(&b), "case {}: records", c.index);
                if got.is_some() {
                    added += 1;
                } else {
                    missed += 1;
                }
            }
        }
    }
    assert!(added > 0 && missed > 0 && refused > 0, "{added} {missed} {refused}");
}

/// The queue's 0x80 bytes as the port's entries, with the bytes `+0xD..+0x10` of each record taken from `from`.
fn queue_bytes(q: &[SourceEntry; SOURCE_QUEUE_LEN], from: &[u8]) -> Vec<u8> {
    let mut out = from.to_vec();
    for (i, e) in q.iter().enumerate() {
        let at = i * 0x10;
        out[at..at + 4].copy_from_slice(&e.handle.to_le_bytes());
        out[at + 4..at + 8].copy_from_slice(&e.playlist.to_le_bytes());
        out[at + 8..at + 12].copy_from_slice(&e.radius.to_bits().to_le_bytes());
        out[at + 12] = e.flag;
    }
    out
}

/// `0x0066DD80` against `SourceMusicBlock::activate_source`: the whole queue. The component rows are those the spec's
/// pools hold for the key (index 1 of each), the gate is the byte `0x00DF67F4`.
#[test]
fn fn_0066dd80_activate_source() {
    let v = load(include_str!("fn_vectors/0066dd80.vec"), "0x0066dd80", 187);
    let (mut queued, mut not_queued, mut by_health, mut by_scene) = (0, 0, 0, 0);
    for c in &v.cases {
        let (key, gate, queue) = (c.input_u32(0), c.inputs[1][0] != 0, &c.inputs[4]);
        assert_eq!(key, 1, "case {}", c.index);
        let held = |keys: &[u8]| word(keys, 4) == key;
        let row = held(&c.inputs[6]).then(|| (word(&c.inputs[8], 8), f32::from_bits(word(&c.inputs[8], 12))));
        let health = held(&c.inputs[10]).then(|| f32::from_bits(word(&c.inputs[12], 12)));
        let scene = held(&c.inputs[14]).then(|| c.inputs[16][0x3A]);
        let mut b = SourceMusicBlock::initial();
        b.queue = std::array::from_fn(|i| {
            let r = &queue[i * 0x10..];
            SourceEntry { handle: word(r, 0), playlist: word(r, 4), radius: f32::from_bits(word(r, 8)), flag: r[12] }
        });
        let got = b.activate_source(key, row, health, scene, gate);
        let (mut exe, mut port) = (c.outputs[0].clone(), queue_bytes(&b.queue, queue));
        if row.is_some_and(|r| signalling(r.1.to_bits())) {
            for side in [&mut exe, &mut port] {
                for i in 0..SOURCE_QUEUE_LEN {
                    let at = i * 0x10 + 8;
                    let bits = quieted(word(side, at));
                    side[at..at + 4].copy_from_slice(&bits.to_le_bytes());
                }
            }
        }
        assert_eq!(exe, port, "case {}: row {row:?} health {health:?} scene {scene:?} gate {gate}", c.index);
        if got.is_some() {
            queued += 1;
            if health.is_some_and(|h| h > 0.0) {
                by_health += 1;
            } else {
                by_scene += 1;
            }
        } else {
            not_queued += 1;
        }
    }
    assert!(queued > 0 && not_queued > 0 && by_health > 0 && by_scene > 0, "{queued} {not_queued} {by_health} {by_scene}");
}
