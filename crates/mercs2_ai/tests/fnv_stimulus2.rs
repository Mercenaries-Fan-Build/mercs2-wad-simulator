//! The stimulus system's functions (`mercs2_ai::stimulus`) against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item, and compares what the exe captured bit for bit.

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
}

use mercs2_ai::stimulus::{any_non_finite, emitter_position, Emitter, IdPool, Listener};
use support::{load, returned, word};

/// The listener of spec `0058af00.yaml`: its fields as the spec's heap block `lis` holds them (position at `+8`, `+0xC`, `+0x10`;
/// the box `0x433EB0` copies from `+0xC8`).
struct SpecListener<'a>(&'a [u8]);

impl Listener for SpecListener<'_> {
    fn position(&self) -> [f32; 3] {
        [8, 12, 16].map(|o| f32::from_bits(word(self.0, o)))
    }

    fn local_box(&self) -> [f32; 6] {
        [0xC8, 0xCC, 0xD0, 0xD4, 0xD8, 0xDC].map(|o| f32::from_bits(word(self.0, o)))
    }
}

/// What the port leaves of a record buffer after `emitter_position`: the input bytes with the words the item owns replaced.
fn patched(rec_in: &[u8], e: &Emitter) -> Vec<u8> {
    let mut out = rec_in.to_vec();
    for (i, v) in e.at.iter().enumerate() {
        out[0x28 + 4 * i..0x2C + 4 * i].copy_from_slice(&v.to_bits().to_le_bytes());
    }
    for (i, v) in e.centre.iter().enumerate() {
        out[0x68 + 4 * i..0x6C + 4 * i].copy_from_slice(&v.to_bits().to_le_bytes());
    }
    // the exe tests the byte against 0 and writes 1 only over a 0; the port's flag is a bool, so a byte that was already non-zero stays as it was
    if rec_in[0x74] == 0 {
        out[0x74] = u8::from(e.centred);
    }
    out
}

fn emitter_of(rec: &[u8]) -> Emitter {
    let fl = |o: usize| f32::from_bits(word(rec, o));
    Emitter { owner: word(rec, 0x44), at: [fl(0x28), fl(0x2C), fl(0x30)], centre: [fl(0x68), fl(0x6C), fl(0x70)], centred: rec[0x74] != 0 }
}

/// `0x58AF00`, the listener path (`0058af00.yaml`): the listener's position (the origin when it is not finite), the middle of its
/// box taken once; the answer is 0. Every byte of the 0x80-byte record is compared.
#[test]
fn fn_0058af00_emitter_position_listener() {
    let v = load(include_str!("fn_vectors/0058af00.vec"), "0x0058af00");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut origin, mut taken, mut kept) = (0, 0, 0);
    for c in ok {
        let rec_in = &c.inputs[1];
        assert_eq!((rec_in.len(), c.inputs[3].len()), (0x80, 0xF0));
        let mut e = emitter_of(rec_in);
        let frame = [0x10, 0x14, 0x18, 0x1C].map(|o| f32::from_bits(word(&c.inputs[0], o)));
        let was_centred = e.centred;
        let answer = emitter_position(frame, &mut e, Some(&SpecListener(&c.inputs[3])), &|_| None);
        assert_eq!(c.output_u32(0) as u8, u8::from(answer), "case {} answer", c.index);
        assert_eq!(c.outputs[1], patched(rec_in, &e), "case {} record", c.index);
        if any_non_finite(&SpecListener(&c.inputs[3]).position()) { origin += 1 }
        if was_centred { kept += 1 } else { taken += 1 }
    }
    assert!(origin > 5 && taken > 5 && kept > 5, "every branch is reached: {origin} {taken} {kept}");
}

/// `0x58AF00`, the path with no listener (`0058af00_b.yaml`): the owner's row from the table gives the scale; the position is the
/// third column of the frame's rotation times it; AL is 1, or 0 when the owner has no row.
#[test]
fn fn_0058af00_emitter_position_row() {
    let v = load(include_str!("fn_vectors/0058af00_b.vec"), "0x0058af00");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut found, mut missing) = (0, 0);
    for c in ok {
        let rec_in = &c.inputs[1];
        let (keys, rows) = (&c.inputs[3], &c.inputs[5]);
        // the exe's table, read as it holds it: the owner's slot is its key modulo 16 and the row is found when that slot holds the key
        let scale = |owner: u32| (word(keys, 4 * (owner % 16) as usize) == owner).then(|| f32::from_bits(word(rows, 0x38)));
        let mut e = emitter_of(rec_in);
        let frame = [0x10, 0x14, 0x18, 0x1C].map(|o| f32::from_bits(word(&c.inputs[0], o)));
        let answer = emitter_position(frame, &mut e, None, &scale);
        assert_eq!(c.output_u32(0) as u8, u8::from(answer), "case {} answer", c.index);
        let want = c.outputs[1].clone();
        let got = patched(rec_in, &e);
        // the exe's NaN from an invalid operation is 0xFFC00000 and this machine's 0x7FC00000 (BRIEF_LANE.md, main 2026-12-22)
        for (i, (g, w)) in got.chunks(4).zip(want.chunks(4)).enumerate() {
            let (g, w) = (word(g, 0), word(w, 0));
            assert!(g == w || (w == 0xFFC0_0000 && g == 0x7FC0_0000), "case {} word {i:#x}: exe {w:#x} port {g:#x}", c.index);
        }
        if answer { found += 1 } else { missing += 1 }
    }
    assert!(found > 50 && missing > 20, "both paths are reached: {found} {missing}");
}

/// `0x822D40`: any of three floats is an infinity or a NaN. The exe answers in the whole of `eax`, 0 or 1.
#[test]
fn fn_00822d40_any_non_finite() {
    let v = load(include_str!("fn_vectors/00822d40.vec"), "0x00822d40");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    assert!(ok.len() > 100);
    let (mut yes, mut no) = (0, 0);
    for c in ok {
        let p = [f32::from_bits(word(&c.inputs[0], 0)), f32::from_bits(word(&c.inputs[0], 4)), f32::from_bits(word(&c.inputs[0], 8))];
        let got = u32::from(any_non_finite(&p));
        assert_eq!(c.output_u32(0), got, "case {} {:?}", c.index, p);
        if got == 1 { yes += 1 } else { no += 1 }
    }
    assert!(yes > 10 && no > 10, "both answers are reached: {yes} {no}");
}

/// `0x588980` (the body `0x5F96B0`): the id pool's object and its block of 0x1000 entries, every word.
#[test]
fn fn_00588980_id_pool_new() {
    let v = load(include_str!("fn_vectors/00588980.vec"), "0x00588980");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (1, 0));
    let c = ok[0];
    let pool = IdPool::new();
    let obj = &c.outputs[1];
    assert_eq!(word(obj, 0), 0x0C00_0000, "the block is the allocator's first");
    assert_eq!(word(obj, 4) as i32, pool.base);
    assert_eq!(word(obj, 8), pool.first);
    assert_eq!(word(obj, 12), pool.last);
    let block = &c.outputs[2];
    assert_eq!(block.len(), 0x2000);
    assert_eq!(pool.next.len(), 0x1000);
    for (i, e) in pool.next.iter().enumerate() {
        assert_eq!(u16::from_le_bytes([block[2 * i], block[2 * i + 1]]), *e, "entry {i}");
    }
}

/// The seven slots `[0xED9C60..]` from a captured buffer.
fn queues_of(b: &[u8]) -> [u32; 7] {
    std::array::from_fn(|i| word(b, 4 * i))
}

/// `0x58B410`: the id pool is made when there is none, the seven slots are left (set here), `[0x1175E50]` becomes 1. The
/// object's four words and its 0x2000-byte block are the exe's, the pointer is the harness's first block.
#[test]
fn fn_0058b410_start() {
    use mercs2_ai::stimulus::StimulusSystem;
    let v = load(include_str!("fn_vectors/0058b410.vec"), "0x0058b410");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (3, 0));
    let (mut made, mut kept) = (0, 0);
    for c in ok {
        let had = word(&c.inputs[0], 0);
        let mut s = StimulusSystem { pool: (had != 0).then(|| IdPool { next: vec![], base: 0, first: 7, last: 9 }), queues: queues_of(&c.inputs[2]), ready: c.inputs[1][0] != 0, ..Default::default() };
        s.start();
        assert_eq!(u32::from(s.pool.is_some()), u32::from(word(&c.outputs[0], 0) != 0), "case {} pool pointer", c.index);
        assert_eq!(u8::from(s.ready), c.outputs[1][0], "case {} ready", c.index);
        assert_eq!(s.queues, queues_of(&c.outputs[2]), "case {} queues", c.index);
        if had == 0 {
            made += 1;
            let (obj, block) = (&c.outputs[3], &c.outputs[4]);
            let p = s.pool.as_ref().expect("the pool is made");
            assert_eq!(word(obj, 0), 0x0C00_0020, "the block is the allocator's second");
            assert_eq!((word(obj, 4) as i32, word(obj, 8), word(obj, 12)), (p.base, p.first, p.last));
            let entries: Vec<u16> = block.chunks(2).map(|h| u16::from_le_bytes([h[0], h[1]])).collect();
            assert_eq!(entries, p.next, "case {} entries", c.index);
        } else {
            kept += 1;
            assert_eq!(s.pool, Some(IdPool { next: vec![], base: 0, first: 7, last: 9 }), "a pool that exists is kept");
            assert_eq!(word(&c.outputs[0], 0), had, "the exe's pointer is the one it had");
        }
    }
    assert_eq!((made, kept), (2, 1));
}

/// `0x58B5D0`: the seven slots (none set here) and the ready byte are cleared.
#[test]
fn fn_0058b5d0_release() {
    use mercs2_ai::stimulus::StimulusSystem;
    let v = load(include_str!("fn_vectors/0058b5d0.vec"), "0x0058b5d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (2, 0));
    for c in ok {
        let mut s = StimulusSystem { ready: c.inputs[0][0] != 0, ..Default::default() };
        s.release();
        assert_eq!(u8::from(s.ready), c.outputs[0][0], "case {} ready", c.index);
        assert_eq!(s.queues, queues_of(&c.outputs[1]), "case {} queues", c.index);
    }
}

/// `0x58B450`, the branch with no pool (the exe cannot free a block the harness did not make): `0x58B5D0`, the pool stays none.
#[test]
fn fn_0058b450_stop_without_pool() {
    use mercs2_ai::stimulus::StimulusSystem;
    let v = load(include_str!("fn_vectors/0058b450_b.vec"), "0x0058b450");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (2, 0));
    for c in ok {
        let mut s = StimulusSystem { ready: c.inputs[1][0] != 0, ..Default::default() };
        s.stop();
        assert_eq!(u32::from(s.pool.is_some()), word(&c.outputs[0], 0), "case {} pool", c.index);
        assert_eq!(u8::from(s.ready), c.outputs[1][0], "case {} ready", c.index);
        assert_eq!(s.queues, queues_of(&c.outputs[2]), "case {} queues", c.index);
    }
}

/// `0x58B4F0` (body `0x4F1700`) with no records and no pool: while running, `0x58B5D0` and the stop; otherwise nothing.
#[test]
fn fn_0058b4f0_shutdown() {
    use mercs2_ai::stimulus::StimulusSystem;
    let v = load(include_str!("fn_vectors/0058b4f0.vec"), "0x0058b4f0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0));
    let (mut ran, mut idle) = (0, 0);
    for c in ok {
        let running = c.inputs[0][0] != 0;
        let mut s = StimulusSystem { running, records: word(&c.inputs[1], 0) as i32, ready: c.inputs[2][0] != 0, ..Default::default() };
        assert!(s.records <= 0, "the port logs the clearing of records the exe does through 0x58B340; the spec has none");
        s.shutdown();
        assert_eq!(u8::from(s.running), c.outputs[0][0], "case {} running", c.index);
        assert_eq!(s.records as u32, word(&c.outputs[1], 0), "case {} records", c.index);
        assert_eq!(u32::from(s.pool.is_some()), word(&c.outputs[2], 0), "case {} pool", c.index);
        assert_eq!(u8::from(s.ready), c.outputs[3][0], "case {} ready", c.index);
        assert_eq!(s.queues, queues_of(&c.outputs[4]), "case {} queues", c.index);
        if running { ran += 1 } else { idle += 1 }
    }
    assert!(ran > 3 && idle > 3, "both paths: {ran} {idle}");
}
