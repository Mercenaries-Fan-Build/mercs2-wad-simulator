//! The profile's save-game functions against the exe's own bytes: each test reads the vectors file that `mercs2_probe
//! fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the
//! port's own item and compares what the exe wrote.

use mercs2_formats::fn_vectors::{End, Vectors};
use mercs2_player::profile::{
    save_date_text, LocalTime, OptionGlobals, PlayerProfile, SaveBuffer, SaveList, SaveRecord, SaveSelect, RECORD_COUNT,
    SAVE_BUFFER_LEN,
};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

/// The value the specs' `_time64` stub returns.
const TIME: u32 = 0x48F2_C77C;

/// The bytes of the profile (from its first) that the tests map: through the manager's last word used here.
const PROFILE_LEN: usize = 0xA890;

/// The end of the save-game list.
const LIST_END: usize = 0x37D8 + 0x90 * RECORD_COUNT;

fn load(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert!(!v.cases.is_empty(), "the vectors file has cases");
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}: the exe did not return", c.index);
    }
    v
}

fn word_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().expect("a word is 4 bytes"))
}

fn half_at(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn wide<const N: usize>(b: &[u8], off: usize) -> [u16; N] {
    std::array::from_fn(|i| half_at(b, off + 2 * i))
}

fn record_at(b: &[u8], off: usize) -> SaveRecord {
    SaveRecord {
        header: b[off..off + 0x48].try_into().expect("0x48 bytes"),
        present: b[off + 0x48],
        damaged: b[off + 0x49],
        name: wide(b, off + 0x4A),
    }
}

fn put(b: &mut [u8], off: usize, bytes: &[u8]) {
    b[off..off + bytes.len()].copy_from_slice(bytes);
}

fn put_wide(b: &mut [u8], off: usize, w: &[u16]) {
    for (i, c) in w.iter().enumerate() {
        put(b, off + 2 * i, &c.to_le_bytes());
    }
}

fn put_record(b: &mut [u8], off: usize, r: &SaveRecord) {
    put(b, off, &r.header);
    b[off + 0x48] = r.present;
    b[off + 0x49] = r.damaged;
    put_wide(b, off + 0x4A, &r.name);
}

/// The port's profile with every field it holds read from the exe's profile bytes `b`.
fn profile_from(b: &[u8]) -> PlayerProfile {
    // A block that ends before the manager's words leaves them at the default.
    let mut p = PlayerProfile {
        server_online: b[0x10],
        dirty: b[0x11] != 0,
        flags_12_16: b[0x12..0x17].try_into().expect("5 bytes"),
        play_time: word_at(b, 0x28),
        cash: word_at(b, 0x2C) as i32,
        fuel: word_at(b, 0x30) as i32,
        timestamp: u64::from(word_at(b, 0x38)) | u64::from(word_at(b, 0x3C)) << 32,
        contract: b[0x40..0x60].try_into().expect("32 bytes"),
        byte_60: b[0x60],
        character: b[0x61],
        upgrade: b[0x62],
        costume: b[0x63],
        bytes_64: b[0x64..0x68].try_into().expect("4 bytes"),
        words_68: [word_at(b, 0x68), word_at(b, 0x6C)],
        item_c4: b[0xC4],
        server_accept: b[0xB5],
        ea_agreement: b[0xB7],
        item_c2: b[0xC2],
        brightness: b[0xC7],
        join_savegame: word_at(b, 0x198),
        join_friendly_fire: b[0x19C],
        item_19d: b[0x19D],
        join_filter_map: b[0x19E..0x1DE].try_into().expect("64 bytes"),
        join_filter_mission: b[0x1DE..0x21E].try_into().expect("64 bytes"),
        save_name: wide(b, 0x21E),
        available_costumes: b[0x25E],
        autosave_enabled: b[0x25F] != 0,
        fuel_capacity: word_at(b, 0x30C) as i32,
        ..PlayerProfile::default()
    };
    if b.len() >= 0xA86A {
        p.load_newest = b[0xA866];
        p.flag_a867 = b[0xA867];
        p.flag_a869 = b[0xA869];
    }
    if b.len() >= 0xA884 {
        p.pending_save = word_at(b, 0xA87C) as i32;
        p.current_save = word_at(b, 0xA880) as i32;
    }
    p
}

/// The save-game list read from the exe's profile bytes `b`; a block that ends before it leaves it at the default.
fn saves_from(b: &[u8]) -> SaveList {
    let mut s = SaveList::default();
    if b.len() >= LIST_END {
        for (i, r) in s.records.iter_mut().enumerate() {
            *r = record_at(b, 0x37D8 + 0x90 * i);
        }
    }
    s
}

/// `b` with every field the port's profile and list hold written back at its offset.
fn profile_into(p: &PlayerProfile, s: &SaveList, b: &mut [u8]) {
    b[0x10] = p.server_online;
    b[0x11] = u8::from(p.dirty);
    put(b, 0x12, &p.flags_12_16);
    put(b, 0x28, &p.play_time.to_le_bytes());
    put(b, 0x2C, &p.cash.to_le_bytes());
    put(b, 0x30, &p.fuel.to_le_bytes());
    put(b, 0x38, &p.timestamp.to_le_bytes());
    put(b, 0x40, &p.contract);
    b[0x60] = p.byte_60;
    b[0x61] = p.character;
    b[0x62] = p.upgrade;
    b[0x63] = p.costume;
    put(b, 0x64, &p.bytes_64);
    put(b, 0x68, &p.words_68[0].to_le_bytes());
    put(b, 0x6C, &p.words_68[1].to_le_bytes());
    b[0xC4] = p.item_c4;
    b[0xB5] = p.server_accept;
    b[0xB7] = p.ea_agreement;
    b[0xC2] = p.item_c2;
    b[0xC7] = p.brightness;
    put(b, 0x198, &p.join_savegame.to_le_bytes());
    b[0x19C] = p.join_friendly_fire;
    b[0x19D] = p.item_19d;
    put(b, 0x19E, &p.join_filter_map);
    put(b, 0x1DE, &p.join_filter_mission);
    if b.len() >= 0x25E {
        put_wide(b, 0x21E, &p.save_name);
    }
    if b.len() >= 0x310 {
        b[0x25E] = p.available_costumes;
        b[0x25F] = u8::from(p.autosave_enabled);
        put(b, 0x30C, &p.fuel_capacity.to_le_bytes());
    }
    if b.len() >= LIST_END {
        for (i, r) in s.records.iter().enumerate() {
            put_record(b, 0x37D8 + 0x90 * i, r);
        }
    }
    if b.len() >= 0xA86A {
        b[0xA866] = p.load_newest;
        b[0xA867] = p.flag_a867;
        b[0xA869] = p.flag_a869;
    }
    if b.len() >= 0xA884 {
        put(b, 0xA87C, &p.pending_save.to_le_bytes());
        put(b, 0xA880, &p.current_save.to_le_bytes());
    }
}

/// Which bytes of `len` profile bytes the port holds: those `profile_into` gives the same value over two fills.
fn held(p: &PlayerProfile, s: &SaveList, len: usize) -> Vec<bool> {
    let (mut a, mut b) = (vec![0u8; len], vec![0xFFu8; len]);
    profile_into(p, s, &mut a);
    profile_into(p, s, &mut b);
    a.iter().zip(&b).map(|(x, y)| x == y).collect()
}

fn buffer_from(bytes: &[u8]) -> Box<SaveBuffer> {
    let mut b = Box::new([0u8; SAVE_BUFFER_LEN]);
    b[..bytes.len()].copy_from_slice(bytes);
    b
}

/// The stub index of each recorded call, `words` giving each stub's recorded argument words.
fn call_order(calls: &[u8], words: &[usize]) -> Vec<u32> {
    let mut at = 4;
    let mut out = Vec::new();
    assert!(word_at(calls, 0) <= 16, "a case makes a handful of calls, not {}", word_at(calls, 0));
    for _ in 0..word_at(calls, 0) {
        let stub = word_at(calls, at);
        out.push(stub);
        at += 8 + 4 * words[stub as usize];
    }
    out
}

/// `0x00636370`: the save-game list's order.
#[test]
fn fn_00636370_record_order() {
    let v = load(include_str!("fn_vectors/00636370.vec"), "0x00636370");
    let mut seen = [0usize; 3];
    for c in &v.cases {
        let (a, b) = (record_at(&pad(&c.inputs[0]), 0), record_at(&pad(&c.inputs[1]), 0));
        let port = SaveRecord::order(&a, &b);
        assert_eq!(port as u32, word_at(&c.outputs[0], 0), "case {}", c.index);
        seen[(port.signum() + 1) as usize] += 1;
    }
    assert!(seen.iter().all(|&n| n > 3), "all three answers: {seen:?}");
}

fn pad(bytes: &[u8]) -> Vec<u8> {
    let mut v = bytes.to_vec();
    v.resize(0x90, 0);
    v
}

/// `0x00633EC0`: the record's constructor.
#[test]
fn fn_00633ec0_record_clear() {
    let v = load(include_str!("fn_vectors/00633ec0.vec"), "0x00633ec0");
    for c in &v.cases {
        let before = &c.inputs[0];
        let mut r = record_at(before, 0);
        r.clear();
        let mut expected = before.clone();
        put_record(&mut expected, 0, &r);
        assert_eq!(c.outputs[0], expected, "case {}", c.index);
    }
}

/// `0x00634645`: the record constructor over the whole list, at `profile+0x37D8`.
#[test]
fn fn_00634645_clear_records() {
    let v = load(include_str!("fn_vectors/00634645.vec"), "0x00634645");
    let mut cleared = 0;
    for c in &v.cases {
        let before = &c.inputs[1];
        let mut s = saves_from_records(before);
        cleared += usize::from(s.flagged_record_count() > 0);
        s.clear_records();
        let mut expected = before.clone();
        for (i, r) in s.records.iter().enumerate() {
            put_record(&mut expected, 0x37D8 + 0x90 * i, r);
        }
        assert_eq!(c.outputs[0], expected, "the whole profile block, case {}", c.index);
    }
    assert!(cleared >= 1, "a list that held saves is cleared");
}

/// The records of a profile block shorter than [`PROFILE_LEN`].
fn saves_from_records(b: &[u8]) -> SaveList {
    let mut s = SaveList::default();
    for (i, r) in s.records.iter_mut().enumerate() {
        *r = record_at(b, 0x37D8 + 0x90 * i);
    }
    s
}

/// `0x00634990`: the block's defaults, byte for byte on a save buffer with a bad header
/// ([`PlayerProfile::read_save_games`]) and field for field ([`PlayerProfile::clear_block`]).
#[test]
fn fn_00634990_block_defaults() {
    let v = load(include_str!("fn_vectors/00634990.vec"), "0x00634990");
    for c in &v.cases {
        let (block, version) = (&c.inputs[0], word_at(&c.inputs[1], 0));
        let after = &c.outputs[0];
        let mut buffer = Box::new([0u8; SAVE_BUFFER_LEN]);
        buffer[8..].copy_from_slice(block);
        assert!(word_at(block, 0) != 4 || word_at(block, 4) != 0x3458, "case {}: a bad header", c.index);
        let mut p = PlayerProfile::default();
        p.read_save_games(&mut SaveList::default(), Some(&mut [Some(&mut *buffer)]), version, TIME);
        assert_eq!(&buffer[8..], &after[..], "case {}", c.index);

        let mut full = vec![0u8; 0x3470];
        full[0x18..].copy_from_slice(block);
        let mut p = profile_from(&full);
        p.clear_block();
        let mut expected = full.clone();
        expected[0x18..].copy_from_slice(after);
        let s = SaveList::default();
        let mask = held(&p, &s, full.len());
        let mut port = full.clone();
        profile_into(&p, &s, &mut port);
        for i in 0x18..full.len() {
            if mask[i] {
                assert_eq!(port[i], expected[i], "held byte {i:#x}, case {}", c.index);
            }
        }
    }
}

/// `0x006345B0`: the profile's flag reset with the block defaults it runs.
#[test]
fn fn_006345b0_reset_flags() {
    let v = load(include_str!("fn_vectors/006345b0.vec"), "0x006345b0");
    for c in &v.cases {
        let before = &c.inputs[0];
        let after = &c.outputs[0];
        let mut p = profile_from(before);
        p.reset_flags();
        let s = saves_from(before);
        let mut port = before.clone();
        profile_into(&p, &s, &mut port);
        let mask = held(&p, &s, before.len());
        for i in 0..before.len() {
            // The records are not written; the other held bytes are the port's, and nothing outside the block moves
            // but the flag bytes.
            if mask[i] {
                assert_eq!(port[i], after[i], "held byte {i:#x}, case {}", c.index);
            } else if !(0x18..0x3470).contains(&i) {
                assert_eq!(before[i], after[i], "unheld byte {i:#x}, case {}", c.index);
            }
        }
    }
}

/// `0x00633F20`: the profile singleton's constructor, on the bytes the port holds. The record's dword `+0x0C` and the
/// name's later characters are not written by the exe.
#[test]
fn fn_00633f20_constructed() {
    let v = load(include_str!("fn_vectors/00633f20.vec"), "0x00633f20");
    let c = &v.cases[0];
    assert_eq!(word_at(&c.outputs[0], 0), 0x0157_8A88, "the captured bytes are those of the object the exe returns");
    let after = &c.outputs[1];
    let (p, s) = PlayerProfile::constructed();
    let mut port = vec![0u8; after.len()];
    profile_into(&p, &s, &mut port);
    let mask = held(&p, &s, after.len());
    let mut compared = 0;
    for i in 0..after.len() {
        let in_list = (0x37D8..0x37D8 + 0x90 * RECORD_COUNT).contains(&i);
        let rel = if in_list { (i - 0x37D8) % 0x90 } else { 0 };
        if !mask[i] || in_list && ((0x0C..0x10).contains(&rel) || rel >= 0x4C) {
            continue;
        }
        compared += 1;
        assert_eq!(port[i], after[i], "byte {i:#x}");
    }
    assert!(compared > 200 * 0x40, "compared {compared} bytes");
}

/// `0x006357A0`: the default save name.
#[test]
fn fn_006357a0_default_save_name() {
    let v = load(include_str!("fn_vectors/006357a0.vec"), "0x006357a0");
    for c in &v.cases {
        let before = &c.inputs[0];
        let mut p = PlayerProfile { save_name: wide(before, 0x21E), ..PlayerProfile::default() };
        p.set_default_save_name(TIME);
        let mut expected = before.clone();
        put_wide(&mut expected, 0x21E, &p.save_name);
        assert_eq!(c.outputs[0], expected, "case {}", c.index);
    }
}

/// `0x00635720`: the profile reset. `0x006366C0` (stub 0) is not ported; stub 1 is `_time64`.
#[test]
fn fn_00635720_profile_reset_part() {
    let v = load(include_str!("fn_vectors/00635720.vec"), "0x00635720");
    let (mut cleared, mut kept) = (0, 0);
    for c in &v.cases {
        let before = &c.inputs[0];
        // Every held field starts from the exe's bytes, so a field the port leaves alone differs.
        let mut p = profile_from(before);
        let s = saves_from(before);
        p.reset(&s, TIME);
        let mut port = before.clone();
        profile_into(&p, &s, &mut port);
        assert_eq!(c.outputs[0], port, "the whole profile block, case {}", c.index);
        assert_eq!(call_order(&c.outputs[1], &[0, 1]), [1, 0], "_time64 then 0x006366C0, case {}", c.index);
        if before[0xA867] != 0 {
            if s.flagged_record_count() > 0 {
                cleared += 1;
            } else {
                kept += 1;
            }
        }
    }
    assert!(cleared >= 1 && kept >= 1, "both branches of the count test: {cleared} cleared, {kept} kept");
}

/// `0x006363B0`: the save-game list built from the file buffers. Stub 0 is `0x006357A0` (run by the port itself), stub 1
/// `0x006366C0` (not ported).
#[test]
fn fn_006363b0_read_save_games() {
    let v = load(include_str!("fn_vectors/006363b0.vec"), "0x006363b0");
    let (mut named, mut copied, mut damaged_seen, mut empty) = (0, 0, 0, 0);
    for c in &v.cases {
        let before = &c.inputs[0];
        let table = &c.inputs[1];
        let after = &c.outputs[0];
        // The buffers the table points at, told apart by the slots the spec gives them.
        let known: Vec<(u32, &Vec<u8>)> =
            [0usize, 3, 100, 101, 102].iter().zip(&c.inputs[2..7]).map(|(&slot, b)| (word_at(table, 4 * slot), b)).collect();
        let mut buffers: Vec<Option<Box<SaveBuffer>>> = (0..RECORD_COUNT)
            .map(|i| {
                let ptr = word_at(table, 4 * i);
                (ptr != 0).then(|| buffer_from(known.iter().find(|k| k.0 == ptr).expect("a known buffer").1))
            })
            .collect();
        let mut slots: Vec<Option<&mut SaveBuffer>> = buffers.iter_mut().map(|b| b.as_deref_mut()).collect();
        let mut p = profile_from(before);
        let mut s = saves_from(before);
        let version = word_at(&c.inputs[7], 0);
        damaged_seen += usize::from(p.read_save_games(&mut s, Some(&mut slots), version, TIME));
        empty += usize::from(p.current_save == -1);
        // The bytes the exe rewrote in the file buffers (the state bytes and, for a bad header, the block).
        for (&slot, out) in [0usize, 3, 100, 101, 102].iter().zip(&c.outputs[2..7]) {
            let port = buffers[slot].as_ref().expect("a known slot has a buffer");
            assert_eq!(&port[..out.len()], &out[..], "buffer of slot {slot}, case {}", c.index);
        }
        let mut expected = before.clone();
        profile_into(&p, &s, &mut expected);
        let calls = call_order(&c.outputs[1], &[1, 0]);
        if calls == [0, 1] {
            named += 1;
            // The stubbed 0x006357A0 wrote nothing: the port's own name is checked, then the exe's bytes stand.
            let mut name = PlayerProfile::default();
            name.set_default_save_name(TIME);
            assert_eq!(p.save_name[..14], name.save_name[..14], "case {}", c.index);
            expected[0x21E..0x25E].copy_from_slice(&after[0x21E..0x25E]);
        } else {
            assert_eq!(calls, [1], "case {}", c.index);
        }
        // A copied save buffer also brings the block's bytes the port does not hold; the block header shows the copy.
        let copy = after[0x18..0x1C] != before[0x18..0x1C];
        copied += usize::from(copy);
        let mask = held(&p, &s, after.len());
        let first =(0..after.len()).find(|&i| expected[i] != after[i] && !(copy && (0x10..0x3470).contains(&i) && !mask[i]));
        assert_eq!(first, None, "first differing profile byte, case {}", c.index);
    }
    assert!(
        named >= 1 && copied >= 1 && damaged_seen >= 1 && empty >= 1,
        "named {named}, copied {copied}, damaged {damaged_seen}, empty lists {empty}"
    );
}

/// `0x006363B0` with no buffer table: nothing is written and nothing is called.
#[test]
fn fn_006363b0_no_buffer_table() {
    let v = load(include_str!("fn_vectors/006363b0_null.vec"), "0x006363b0");
    for c in &v.cases {
        let before = &c.inputs[0];
        let (mut p, mut s) = (profile_from(before), saves_from(before));
        assert!(!p.read_save_games(&mut s, None, 3, TIME), "case {}", c.index);
        let mut expected = before.clone();
        profile_into(&p, &s, &mut expected);
        assert_eq!(c.outputs[0], expected, "case {}", c.index);
        assert_eq!(call_order(&c.outputs[1], &[1, 0]), [0u32; 0], "case {}", c.index);
    }
}

/// `0x00636B60`: the save date as text, over the local time the `_localtime64` stub answered.
#[test]
fn fn_00636b60_save_date_text() {
    let v = load(include_str!("fn_vectors/00636b60.vec"), "0x00636b60");
    let mut languages = std::collections::BTreeSet::new();
    for c in &v.cases {
        let tm = &c.inputs[3];
        let field = |i: usize| word_at(tm, 4 * i) as i32;
        let time = LocalTime { second: field(0), minute: field(1), hour: field(2), day: field(3), month: field(4), year: field(5) };
        let language = word_at(&c.inputs[5], 0);
        let mut out: [u8; 0x80] = c.inputs[2][..].try_into().expect("0x80 bytes");
        save_date_text(&time, language, &mut out);
        assert_eq!(c.outputs[0], out, "case {}", c.index);
        languages.insert(language as i32);
    }
    assert!((-1..=9).all(|n| languages.contains(&n)), "{languages:?}");
}

/// `0x00634280`: picking a save-game entry. Stubs: 0 `0x00634170`, 1 `0x00634FA0`, 2 `0x006366C0`.
#[test]
fn fn_00634280_select_save_part() {
    let mut seen = Vec::new();
    for text in [include_str!("fn_vectors/00634280.vec"), include_str!("fn_vectors/00634280_null.vec")] {
        let v = load(text, "0x00634280");
        for c in &v.cases {
            let (before, slot, table) = (&c.inputs[0], word_at(&c.inputs[1], 0) as i32, &c.inputs[2]);
            let buffer = buffer_from(&c.inputs[3]);
            let may = c.inputs[4][0x61] != 0;
            // With no buffer table (`[manager+8]` 0) no slot has a buffer.
            let has_table = word_at(before, 8) != 0;
            let slots: Vec<Option<&SaveBuffer>> = (0..RECORD_COUNT)
                .map(|i| (has_table && word_at(table, 4 * i) != 0).then_some(&*buffer))
                .collect();
            let mut p = profile_from(&pad_profile(before));
            let s = saves_from(&pad_profile(before));
            let port = p.select_save(&s, slot, &slots, may);
            let mut expected = pad_profile(before);
            profile_into(&p, &s, &mut expected);
            assert_eq!(&expected[..before.len()], &c.outputs[0][..], "case {}", c.index);
            let calls: &[u32] = match port {
                SaveSelect::Nothing => &[],
                SaveSelect::ShowName => &[0],
                SaveSelect::Loaded => &[0, 2],
                SaveSelect::Pending => &[1, 2],
            };
            assert_eq!(call_order(&c.outputs[1], &[0, 1, 0]), calls, "case {}", c.index);
            seen.push(port);
        }
    }
    for want in [SaveSelect::Nothing, SaveSelect::ShowName, SaveSelect::Loaded, SaveSelect::Pending] {
        assert!(seen.contains(&want), "{want:?} is reached");
    }
}

fn pad_profile(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    v.resize(PROFILE_LEN, 0);
    v
}

/// `0x006358D0`, the file name: the entry's name, or the profile's with the time, made safe for a file.
#[test]
fn fn_006358d0_save_file_name_part() {
    let v = load(include_str!("fn_vectors/006358d0.vec"), "0x006358d0");
    let (mut unnamed, mut named) = (0, 0);
    for c in &v.cases {
        let (name_in, names, pick, pname) = (&c.inputs[1], &c.inputs[3], word_at(&c.inputs[4], 0) as i32, &c.inputs[6]);
        let p = PlayerProfile { pending_save: pick, ..PlayerProfile::default() };
        let mut s = SaveList::default();
        s.records[0].name = wide(names, 0);
        s.records[1].name = wide(names, 0x90);
        let profile_name: [u16; 33] = wide(pname, 0);
        let mut out: [u16; 32] = wide(name_in, 0);
        assert!(p.save_file_name(&s, &mut out, &profile_name, TIME), "case {}", c.index);
        let mut expected = name_in.clone();
        put_wide(&mut expected, 0, &out);
        assert_eq!(c.outputs[0], expected, "case {}", c.index);
        if s.records[pick as usize].name[0] == 0 {
            unnamed += 1;
        } else {
            named += 1;
        }
    }
    assert!(unnamed >= 2 && named >= 3, "unnamed {unnamed}, named {named}");
}

/// `0x00634A30`: the item setter. Stubs: 0 `0x004BDE40`, 1 `0x006366C0`, 2 `0x00634810`.
#[test]
fn fn_00634a30_set_item_part() {
    let v = load(include_str!("fn_vectors/00634a30.vec"), "0x00634a30");
    let (mut ignored, mut dirtied, mut events) = (0, 0, 0);
    for c in &v.cases {
        let (value, key, record, pname) = (&c.inputs[0], word_at(&c.inputs[2], 0), &c.inputs[3], &c.inputs[8]);
        let mut before = vec![0u8; 0x240];
        before[0x10..].copy_from_slice(record);
        let mut p = profile_from(&pad_profile(&before));
        let s = SaveList::default();
        let mut globals = OptionGlobals {
            dfc340: word_at(&c.inputs[5], 0),
            dfc34d: c.inputs[6][0],
            dfc365: c.inputs[7][0],
        };
        let was_dirty = p.dirty;
        let profile_name: [u16; 33] = wide(pname, 0);
        p.set_item(key, value, &profile_name, &mut globals);
        dirtied += usize::from(!was_dirty && p.dirty);
        let mut expected = before.clone();
        profile_into(&p, &s, &mut expected);
        assert_eq!(&expected[0x10..], &c.outputs[0][..], "the record, case {}", c.index);
        assert_eq!(c.outputs[1][0], p.flag_a869, "+0xA869, case {}", c.index);
        assert_eq!(word_at(&c.outputs[2], 0), globals.dfc340, "case {}", c.index);
        assert_eq!((c.outputs[3][0], c.outputs[4][0]), (globals.dfc34d, globals.dfc365), "case {}", c.index);
        // The event's record is 8 bytes behind one pointer word, plus `0x00634810`'s none.
        let calls = call_order(&c.outputs[5], &[3, 0, 0]);
        ignored += usize::from(calls.is_empty());
        events += usize::from(calls.first() == Some(&0));
    }
    assert!(ignored >= 1 && dirtied >= 10 && events >= 1, "ignored {ignored}, dirtied {dirtied}, events {events}");
}
