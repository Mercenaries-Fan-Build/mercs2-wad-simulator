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
    Chatter, CooldownRows, Cooldowns, Durations, COOLDOWN_ROWS, COOLDOWN_SLOTS, DURATION_SLOTS,
};
use mercs2_formats::fn_vectors::Vectors;
use support::{f, half, load, put, put16, word};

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
