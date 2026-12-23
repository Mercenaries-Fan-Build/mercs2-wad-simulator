//! The `w_explosion` functions of `mercs2_engine::explosion`, against the exe's own bytes: each test reads the vectors file
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine
//! code run in the emulator on the spec's cases), feeds the same inputs to the port's own item, and compares every captured
//! output.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> [--dump <mid-mission.dmp>] --out tests/fn_vectors/<va>.vec`.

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

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    pub fn floats<const N: usize>(b: &[u8]) -> [f32; N] {
        std::array::from_fn(|i| f32::from_bits(word(b, 4 * i)))
    }

    /// What `fstp dword` makes of the captured `st0` (ten bytes: the 64-bit significand, then sign and exponent): a
    /// finite value rounds once to a float; infinity keeps its sign; a NaN keeps its sign and the top of its payload.
    pub fn st0_as_f32(b: &[u8]) -> u32 {
        let mant = u64::from_le_bytes(b[0..8].try_into().expect("eight bytes"));
        let se = u16::from_le_bytes([b[8], b[9]]);
        let (sign, exp) = (u32::from(se >> 15), i32::from(se & 0x7FFF));
        if exp == 0x7FFF {
            let frac = mant & 0x7FFF_FFFF_FFFF_FFFF;
            return if frac == 0 { sign << 31 | 0x7F80_0000 } else { sign << 31 | 0x7F80_0000 | (frac >> 40) as u32 };
        }
        if mant == 0 {
            return sign << 31;
        }
        let value = mant as f64 * 2f64.powi(exp - 16383 - 63);
        (if sign == 1 { -value } else { value } as f32).to_bits()
    }

    /// The finite `st0` as a double: the 64-bit significand times its power of two (exact where the low 11 bits are zero).
    pub fn st0_as_f64(b: &[u8]) -> f64 {
        let mant = u64::from_le_bytes(b[0..8].try_into().expect("eight bytes"));
        let se = u16::from_le_bytes([b[8], b[9]]);
        let value = if mant == 0 { 0.0 } else { mant as f64 * 2f64.powi(i32::from(se & 0x7FFF) - 16383 - 63) };
        if se >> 15 == 1 { -value } else { value }
    }

    /// An invalid operation gives `0xFFC00000` on any x86 processor and `0x7FC00000` on the arm64 machine the tests run on
    /// (BRIEF_LANE.md, "The NaN an invalid operation gives"): those two compare equal, nothing else is loosened.
    pub fn same_with_invalid_nan(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

/// The calls a spec's stubs recorded (`capture: calls`): `u32 count`, then per call `u32 stub index, u32 return address`
/// and one word per declared argument (`words[i]` is the argument count of stub `i`; none of these records bytes behind a
/// pointer). Each call is `(stub, its words)`.
fn stub_calls(b: &[u8], words: &[usize]) -> Vec<(u32, Vec<u32>)> {
    let mut at = 4;
    let count = support::word(b, 0);
    assert!(count <= 2, "the functions make at most two calls, the capture says {count}");
    (0..count)
        .map(|_| {
            let stub = support::word(b, at);
            let args = (0..words[stub as usize]).map(|i| support::word(b, at + 8 + 4 * i)).collect();
            at += 8 + 4 * words[stub as usize];
            (stub, args)
        })
        .collect()
}

/// A [`WindSpheres`](mercs2_engine::explosion::WindSpheres) that records what the port asks of the sphere table; `found`
/// is what the entry lookup answers, `handle` what an add answers.
#[derive(Default)]
struct Recorder {
    found: bool,
    handle: i32,
    /// `(0, handle)` for a removal, `(1, handle)` for a strength request.
    calls: Vec<(u32, i32)>,
    strength: Option<f32>,
    /// The place, strength and radius of each sphere added.
    added: Vec<[u32; 5]>,
}

impl mercs2_engine::explosion::WindSpheres for Recorder {
    fn add(&mut self, centre: [f32; 3], strength: f32, radius: f32) -> i32 {
        self.added.push([centre[0], centre[1], centre[2], strength, radius].map(f32::to_bits));
        self.handle
    }

    fn remove(&mut self, handle: i32) {
        self.calls.push((0, handle));
    }

    fn set_strength(&mut self, handle: i32, strength: f32) -> bool {
        self.calls.push((1, handle));
        if self.found {
            self.strength = Some(strength);
        }
        self.found
    }
}

/// `0x40BD70(esi = the push)`: the push puts its wind sphere in the table. The add `0x4B0C10` is a recording stub that
/// answers `0xB07` and records the 28 bytes of the entry it is handed. Every returned row compares whether the exe called it,
/// with which table and flag byte (0), the entry (place, strength, radius bit for bit; handle -1 and flag 0 as made), and the
/// object after (every byte: the handle is the one word the function writes in it).
#[test]
fn fn_0040bd70_add_wind() {
    use mercs2_engine::explosion::add_wind;
    let v = load(include_str!("fn_vectors/0040bd70.vec"), "0x0040bd70");
    let (ok, other) = returned(&v);
    assert_eq!(other, 0);
    assert!(ok.len() >= 120);
    let (mut added, mut held, mut faded) = (0, 0, 0);
    for c in ok {
        let before = &c.inputs[0];
        let float = |at| f32::from_bits(support::word(before, at));
        let mut handle = support::word(before, 0x234) as i32;
        let mut rec = Recorder { handle: 0xB07, ..Default::default() };
        add_wind(&mut handle, float(8), float(0x23C), floats::<3>(&before[0x21C..0x228]), float(0x228), &mut rec);
        // A call is the stub, the return address, the entry's address, its 28 bytes, the table and the flag.
        let calls = &c.outputs[0];
        assert_eq!(support::word(calls, 0) as usize, rec.added.len(), "case {}: calls", c.index);
        if let Some(sphere) = rec.added.first() {
            let entry = &calls[16..44];
            assert_eq!(std::array::from_fn::<u32, 5, _>(|i| support::word(entry, 4 * i)), *sphere, "case {}: the entry", c.index);
            assert_eq!((support::word(entry, 0x14), entry[0x18]), (u32::MAX, 0), "case {}: the entry's handle and flag", c.index);
            assert_eq!((support::word(calls, 44), support::word(calls, 48) & 0xFF), (support::word(&c.inputs[3], 0x178), 0), "case {}: table and flag", c.index);
        }
        let mut after = before.clone();
        after[0x234..0x238].copy_from_slice(&handle.to_le_bytes());
        assert_eq!(c.outputs[1], after, "case {}: the object", c.index);
        match (rec.added.len(), support::word(before, 0x234) as i32) {
            (1, -1) => added += 1,
            (0, -1) => faded += 1,
            (0, _) => held += 1,
            other => panic!("case {}: unexpected outcome {other:?}", c.index),
        }
    }
    assert!(added > 0 && held > 0 && faded > 0, "every path reached: {added} added, {held} already held, {faded} too weak");
}

/// `0x40BE70(edi = the push)`: the push's wind sphere weakens with its age. Two vectors files (the entry lookup `0x4B0D00`
/// answers an entry: `0040be70.vec`; answers 0: `0040be70_none.vec`), the lookup and the removal `0x4B0CC0` recorded as
/// stubs. Every returned row compares the calls the exe made (which stub, with which handle, in order), the object after
/// (every byte: the handle is the one word the function writes in it) and, in the first file, the word the exe stored at
/// `entry + 0xC`.
#[test]
fn fn_0040be70_fade_wind() {
    use mercs2_engine::explosion::fade_wind;
    const UNTOUCHED: u32 = 0x5A5A_5A5A;
    let (mut removals, mut sets, mut forgets, mut early) = (0, 0, 0, 0);
    for (text, found) in [(include_str!("fn_vectors/0040be70.vec"), true), (include_str!("fn_vectors/0040be70_none.vec"), false)] {
        let v = load(text, "0x0040be70");
        let (ok, other) = returned(&v);
        assert_eq!(other, 0);
        assert!(ok.len() >= 60);
        for c in ok {
            let before = &c.inputs[0];
            let (age, mut handle, length) = (f32::from_bits(support::word(before, 8)), support::word(before, 0x234) as i32, f32::from_bits(support::word(before, 0x23C)));
            let mut rec = Recorder { found, ..Default::default() };
            fade_wind(&mut handle, age, length, &mut rec);
            // The exe's calls: the removal's handle is its first word, the lookup's its second.
            let made = stub_calls(&c.outputs[0], &[2, 2]);
            // Both callees take the sphere table `[[[0x00E7ADFC]+0x104]+0x178]`: the word the spec put at `ctx + 0x178`.
            let table = support::word(&c.inputs[3], 0x178);
            assert!(made.iter().all(|(s, w)| w[1 - *s as usize] == table), "case {} (found {found}): the table", c.index);
            let exe: Vec<(u32, i32)> = made.into_iter().map(|(s, w)| (s, w[s as usize] as i32)).collect();
            assert_eq!(exe, rec.calls, "case {} (found {found}): calls", c.index);
            let mut after = before.clone();
            after[0x234..0x238].copy_from_slice(&handle.to_le_bytes());
            assert_eq!(c.outputs[1], after, "case {} (found {found}): the object", c.index);
            if found {
                let stored = support::word(&c.outputs[2], 0xC);
                let want = rec.strength.map_or(UNTOUCHED, f32::to_bits);
                assert!(same_with_invalid_nan(stored, want), "case {}: the strength stored at entry + 0xC: exe 0x{stored:08X}, port 0x{want:08X} (age {age}, length {length}, handle {handle}, calls {:?})", c.index, rec.calls);
                // Nothing else of the answered entry's page is written: outside `+0xC` it is the same on every row (the
                // page is the dump's, and the first row, with no handle, calls nothing).
                let (first, page) = (&v.cases[0].outputs[2], &c.outputs[2]);
                assert_eq!((&page[..0xC], &page[0x10..]), (&first[..0xC], &first[0x10..]), "case {}: the rest of the entry", c.index);
            }
            match (exe.first().map(|c| c.0), handle) {
                (None, _) if support::word(before, 0x234) as i32 == -1 => early += 1,
                (Some(0), -1) => removals += 1,
                (Some(1), -1) => forgets += 1,
                (Some(1), _) => sets += 1,
                other => panic!("case {}: unexpected outcome {other:?}", c.index),
            }
        }
    }
    assert!(removals > 0 && sets > 0 && forgets > 0 && early > 0, "every path reached: {removals} removals, {sets} sets, {forgets} forgets, {early} early");
}

/// `0x40B860(ecx = the push, [esp+4] = the delete flags; ret 4)`: the destructor's wind-sphere half. Every returned row
/// compares the calls the exe made (the removal `0x4B0CC0` with the handle, then the free `0x84ACD0` when bit 0 of the flags
/// is set, which is what [`destroy_wind`](mercs2_engine::explosion::destroy_wind) answers) and the object after: the handle
/// forgotten and the base class's table `0x00BA8918` in its first word (`0x40B89A`), every other byte as it was.
#[test]
fn fn_0040b860_destroy_wind() {
    use mercs2_engine::explosion::destroy_wind;
    let v = load(include_str!("fn_vectors/0040b860.vec"), "0x0040b860");
    let (ok, other) = returned(&v);
    assert_eq!(other, 0);
    assert!(ok.len() >= 60);
    let (mut removed, mut freed, mut quiet) = (0, 0, 0);
    for c in ok {
        let before = &c.inputs[0];
        let mut handle = support::word(before, 0x234) as i32;
        let flags = support::word(&c.inputs[1], 0);
        let mut rec = Recorder::default();
        let free = destroy_wind(&mut handle, flags, &mut rec);
        if free {
            rec.calls.push((2, 0));
        }
        let made = stub_calls(&c.outputs[1], &[2, 1]);
        // The removal takes the sphere table (the word at `ctx + 0x178`); the free takes the object, which is what `eax` holds.
        let (table, this) = (support::word(&c.inputs[4], 0x178), support::word(&c.outputs[0], 0));
        assert!(made.iter().all(|(s, w)| if *s == 0 { w[1] == table } else { w[0] == this }), "case {}: table and block", c.index);
        let exe: Vec<(u32, i32)> = made.into_iter().map(|(s, w)| (if s == 0 { 0 } else { 2 }, if s == 0 { w[0] as i32 } else { 0 })).collect();
        assert_eq!(exe, rec.calls, "case {}: calls", c.index);
        let mut after = before.clone();
        after[0..4].copy_from_slice(&0x00BA_8918u32.to_le_bytes());
        after[0x234..0x238].copy_from_slice(&handle.to_le_bytes());
        assert_eq!(c.outputs[2], after, "case {}: the object", c.index);
        removed += usize::from(rec.calls.iter().any(|c| c.0 == 0));
        freed += usize::from(free);
        quiet += usize::from(rec.calls.is_empty());
    }
    assert!(removed > 0 && freed > 0 && quiet > 0, "every path reached: {removed} removed, {freed} freed, {quiet} quiet");
}

use support::{floats, load, returned, same_with_invalid_nan, st0_as_f32};

/// `0x40B610(eax = point, ecx = model matrix, edi = box)`: the distance from a point to an oriented box, in `st0`. Every
/// returned row is compared: the exe's `st0`, stored as a float as its caller does (`0x40C5CC`), against
/// [`mercs2_engine::explosion::box_distance`] on the same point, matrix and box. The rows reach every compare of the
/// function on both sides (inside; beyond max and beyond min on each axis; corners; a rotated model; a model off the origin),
/// and the count checks that the answers include 0 and non-zero values.
#[test]
fn fn_0040b610_box_distance() {
    use mercs2_engine::explosion::{box_distance, box_distance_squared};
    let v = load(include_str!("fn_vectors/0040b610.vec"), "0x0040b610");
    let (ok, other) = returned(&v);
    assert_eq!(other, 0);
    assert!(ok.len() >= 300);
    let (mut zero, mut positive) = (0, 0);
    for c in ok {
        let point = floats::<3>(&c.inputs[0]);
        let model = floats::<16>(&c.inputs[1]);
        let bx = floats::<6>(&c.inputs[2]);
        let exe = st0_as_f32(&c.outputs[0]);
        let port = box_distance(point, &model, &bx).to_bits();
        // All ten bytes of `st0`: the exe's `fsqrt` under the 53-bit control word is the correctly rounded double root of
        // the float sum, whose significand is that of the double (the low 11 bits of the 64 are zero) on every finite row.
        if f32::from_bits(exe).is_finite() {
            let root = f64::from(box_distance_squared(point, &model, &bx)).sqrt();
            let mant = u64::from_le_bytes(c.outputs[0][0..8].try_into().expect("eight bytes"));
            assert_eq!(mant & 0x7FF, 0, "case {}: st0 is rounded to 53 bits", c.index);
            assert_eq!(support::st0_as_f64(&c.outputs[0]).to_bits(), root.to_bits(), "case {}: st0", c.index);
        }
        assert!(same_with_invalid_nan(exe, port), "case {}: exe 0x{exe:08X}, port 0x{port:08X}", c.index);
        if f32::from_bits(exe) == 0.0 {
            zero += 1;
        } else {
            positive += 1;
        }
    }
    assert!(zero > 0 && positive > 0, "both kinds of answer reached: {zero} zero, {positive} positive");
}
