//! Job `i2_audio_02`: the exe functions `0x0083C5C0` and `0x006066A0` against the exe's own bytes. Each test reads the
//! vectors file `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's own item and compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> [--dump <mid-mission.dmp>] --out tests/fn_vectors/<va>.vec`
//! (`006066a0` needs the dump: its D3DX calls run from it).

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

use support::{load, returned, word};

/// `0x83C5C0`, the parameter-name table's binary search (`sounddb.rs`): the port's [`param_search`] runs on the `u32` hashes
/// the object at `0x00DF0100` holds (count = the `u16` at `+0xC`, hashes at `object + [+0x18]`, read from the `mem:`
/// capture, which the search does not write). The exe answers in `ax`: the index, or `0xFFFF`; the upper half of `eax` is
/// not part of the answer (the exe's callers `movzx eax, ax`), so the test compares `ax`.
#[test]
fn fn_0083c5c0_param_search() {
    use mercs2_audio::sounddb::param_search;
    let v = load(include_str!("fn_vectors/0083c5c0.vec"), "0x0083c5c0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (23, 0));
    let (mut found, mut missing, mut empty, mut high_count) = (0, 0, 0, 0);
    for c in ok {
        // Inputs in argument order: the object pointer (eax), the key, the object global.
        assert_eq!(c.inputs.len(), 3, "case {}: object pointer, key, object", c.index);
        let table = &c.outputs[1];
        let count_word = word(table, 0xC);
        let count = usize::from(count_word as u16);
        let off = word(table, 0x18) as usize;
        let hashes: Vec<u32> = (0..count).map(|i| word(table, off + 4 * i)).collect();
        let key = word(&c.inputs[1], 0);
        // The port gets the whole parameter table the object's count word describes: a count word above 0xFFFF would
        // hold that many hashes, of which the exe searches the first `count & 0xFFFF`.
        let ax = match param_search(&hashes, key) {
            Some(i) => {
                found += 1;
                i
            }
            None => {
                missing += 1;
                0xFFFF
            }
        };
        if count == 0 {
            empty += 1;
        }
        if count_word > 0xFFFF {
            high_count += 1;
        }
        assert_eq!(c.output_u32(0) as u16, ax, "case {} key {key:#x} count {count}", c.index);
    }
    assert!(found > 0 && missing > 0 && empty > 0 && high_count > 0, "{found} found, {missing} missing, {empty} empty, {high_count} high");
}

/// The port's `param_search` on a table longer than a `u16` count: only the first `len & 0xFFFF` hashes are searched, as the exe's
/// `movzx ecx, word [eax+0xC]` does.
#[test]
fn fn_0083c5c0_param_search_count_is_the_low_word() {
    use mercs2_audio::sounddb::param_search;
    let mut hashes: Vec<u32> = (0..0x1_0003u32).map(|i| i * 2).collect();
    assert_eq!(param_search(&hashes, 4), Some(2));
    assert_eq!(param_search(&hashes, 6), None);
    hashes.truncate(0x1_0000);
    assert_eq!(param_search(&hashes, 4), None);
}

/// `0x6066A0`, the listener count sync (`spatial.rs`, [`ListenerSet::sync_listeners`]): the port's set is built from the
/// engine object bytes the exe started with (active byte, slot rows, position and velocity of each of the four slots, the
/// count word `+0x18`), the camera record block gives the wanted count and the records, and the whole `0x500`-byte engine
/// object the exe left is compared with what the port holds, byte for byte. The caller's count variable is compared too.
/// The exe's two stubbed calls (`0x830640`, `0x9EE331`: the one-time static initialiser and its `atexit`) are checked to
/// run exactly when the guard byte `0x019C65CC` is clear and the function reaches a guarded point; the port has no
/// counterpart for them.
#[test]
fn fn_006066a0_sync_listeners() {
    use mercs2_audio::spatial::{Listener, ListenerRecord, ListenerSet};
    use mercs2_core::glam::Vec3;

    const ENG: usize = 0x500;
    // Offsets in the engine object (base 0x019C6170).
    const COUNT: usize = 0x18;
    const FLAGS: usize = 0x1C;
    const SLOT: usize = 0x20;
    const SLOT_SIZE: usize = 0x60;
    const GUARD: usize = 0x45C;
    // Offsets in the camera object.
    const WANTED: usize = 0x11C;
    const RECORDS: usize = 0x9C;

    fn vec3(b: &[u8], off: usize) -> Vec3 {
        Vec3::new(f32::from_bits(word(b, off)), f32::from_bits(word(b, off + 4)), f32::from_bits(word(b, off + 8)))
    }
    fn put3(b: &mut [u8], off: usize, v: Vec3) {
        for (k, x) in [v.x, v.y, v.z].into_iter().enumerate() {
            b[off + 4 * k..off + 4 * k + 4].copy_from_slice(&x.to_bits().to_le_bytes());
        }
    }

    let v = load(include_str!("fn_vectors/006066a0.vec"), "0x006066a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (59, 0));
    let (mut grew, mut shrank, mut same, mut empty, mut guard_clear, mut zero_dt) = (0, 0, 0, 0, 0, 0);
    for c in ok {
        // Inputs in argument order: cnt, dt, eng, cam, gp.
        assert_eq!(c.inputs.len(), 5, "case {}: cnt, dt, eng, cam, gp", c.index);
        let cur = c.input_u32(0) as i32;
        let dt = c.input_f32(1);
        let eng = &c.inputs[2];
        let cam = &c.inputs[3];
        assert_eq!(eng.len(), ENG);
        let wanted = word(cam, WANTED) as i32;

        let mut set = ListenerSet::default();
        for i in 0..4 {
            let at = SLOT + SLOT_SIZE * i;
            set.set(
                i,
                Listener {
                    active: eng[FLAGS + i] != 0,
                    side: vec3(eng, at),
                    up: vec3(eng, at + 0x10),
                    forward: vec3(eng, at + 0x20),
                    position: vec3(eng, at + 0x30),
                    velocity: vec3(eng, at + 0x40),
                },
            );
        }
        set.set_engine_count(word(eng, COUNT) as i32);
        let records: Vec<ListenerRecord> = (0..wanted.clamp(0, 4) as usize)
            .map(|j| {
                let at = RECORDS + 0x20 * j;
                ListenerRecord {
                    position: vec3(cam, at),
                    rotation: [f32::from_bits(word(cam, at + 0x10)), f32::from_bits(word(cam, at + 0x14)), f32::from_bits(word(cam, at + 0x18)), f32::from_bits(word(cam, at + 0x1C))],
                }
            })
            .collect();

        let mut count = cur;
        set.sync_listeners(&mut count, wanted, &records, dt);

        // What the port holds, written over the engine object the exe started with: everything the port does not
        // model stays as the exe was given it.
        let mut want = eng.clone();
        want[COUNT..COUNT + 4].copy_from_slice(&set.engine_count().to_le_bytes());
        for i in 0..4 {
            let l = set.slot(i).expect("slots 0..4 exist");
            want[FLAGS + i] = u8::from(l.active);
            let at = SLOT + SLOT_SIZE * i;
            put3(&mut want, at, l.side);
            put3(&mut want, at + 0x10, l.up);
            put3(&mut want, at + 0x20, l.forward);
            put3(&mut want, at + 0x30, l.position);
            put3(&mut want, at + 0x40, l.velocity);
        }
        // A refreshed slot is a whole D3DX matrix: the port's listener holds its three rows' xyz and the position, and
        // the fourth column (0, 0, 0, 1 for a rotation matrix with the position in row 3) is not a port field. The
        // test takes those four words from the exe's output and requires them to be that column.
        for j in 0..wanted.clamp(0, 4) as usize {
            let at = SLOT + SLOT_SIZE * j;
            for (row, w) in [(0usize, 0u32), (1, 0), (2, 0), (3, 0x3F80_0000)] {
                want[at + 0x10 * row + 0xC..at + 0x10 * row + 0x10].copy_from_slice(&w.to_le_bytes());
            }
        }
        // The guard byte: the exe sets bit 0 where it ran the stubbed initialiser (the check below counts the calls).
        let reaches_guard = wanted != cur || wanted > 0;
        if reaches_guard {
            want[GUARD] |= 1;
        }
        let got = &c.outputs[1];
        assert_eq!(got.len(), ENG);
        if let Some(d) = (0..ENG).find(|&d| got[d] != want[d]) {
            panic!("case {} (cur {cur}, wanted {wanted}, dt {dt}): engine byte {d:#x}: exe {:#04x}, port {:#04x}", c.index, got[d], want[d]);
        }
        assert_eq!(c.output_u32(0) as i32, count, "case {}: the caller's count variable", c.index);

        // The stubs: one static initialiser and one atexit registration, in that order, once, and only when the guard was
        // clear and a guarded point was reached (a slot flag changed, or a record was refreshed).
        let calls = &c.outputs[2];
        let n = word(calls, 0);
        let expected = if eng[GUARD] & 1 == 0 && reaches_guard { 2 } else { 0 };
        assert_eq!(n, expected, "case {}: stub calls", c.index);
        if n == 2 {
            // Per call: stub index, return address, then the argument words (none, then one).
            assert_eq!(word(calls, 4), 0, "case {}: first stub", c.index);
            assert_eq!(word(calls, 4 + 8), 1, "case {}: second stub", c.index);
            assert_eq!(word(calls, 4 + 8 + 8), 0x00B0_3A50, "case {}: the atexit argument", c.index);
            guard_clear += 1;
        }
        match wanted.cmp(&cur) {
            std::cmp::Ordering::Greater => grew += 1,
            std::cmp::Ordering::Less => shrank += 1,
            std::cmp::Ordering::Equal => same += 1,
        }
        if wanted <= 0 {
            empty += 1;
        }
        if dt == 0.0 {
            zero_dt += 1;
        }
    }
    assert!(grew > 0 && shrank > 0 && same > 0 && empty > 0 && guard_clear > 0 && zero_dt > 0, "{grew} grew, {shrank} shrank, {same} same, {empty} empty, {guard_clear} guard-clear, {zero_dt} zero-dt");
}
