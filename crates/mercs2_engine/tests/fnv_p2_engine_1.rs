//! The engine crate's pass-2 functions against the exe's own bytes (lane p2_engine_1): each test reads the
//! vectors file that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` ->
//! `<va>.vec`: the exe's machine code run in the emulator on the spec's cases) and feeds the same inputs to the
//! port's own item, comparing every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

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

    /// A NaN in float bits: exponent all ones, mantissa not zero.
    pub fn is_nan_f32(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// A signalling NaN in float bits: a NaN whose top mantissa bit is clear.
    pub fn is_snan_f32(bits: u32) -> bool {
        is_nan_f32(bits) && bits & 0x0040_0000 == 0
    }

    /// Two f32 results compared under the two NaN rules of the lane brief (`BRIEF_LANE.md`, "Signalling NaNs" and
    /// "The NaN an invalid operation gives"). A row with a signalling-NaN input (`snan_row`): both NaN results get
    /// the top mantissa bit set first, because the emulator keeps a signalling NaN's bits through `fld` where the
    /// processor quiets them at the load (Intel's manual, INFERRED: nobody has run it on hardware). The port is
    /// never changed for it. And the invalid-operation NaN: the exe's `0xFFC00000` (x86) and the arm64 machine's
    /// `0x7FC00000` for the same Rust compare equal; nothing else is loosened.
    pub fn same_f32(exe: u32, rust: u32, snan_row: bool) -> bool {
        let (mut e, mut r) = (exe, rust);
        if snan_row {
            if is_nan_f32(e) {
                e |= 0x0040_0000;
            }
            if is_nan_f32(r) {
                r |= 0x0040_0000;
            }
        }
        e == r || (e == 0xFFC0_0000 && r == 0x7FC0_0000)
    }

    /// The f32 bits of an x87 80-bit register value (`st0` as the harness captures it: 10 bytes, the 64-bit
    /// mantissa then the sign and exponent). The value must be one a float can hold, so the conversion is exact:
    /// zero, infinities, NaNs (the payload's top 23 bits), and every finite value that round-trips through f32.
    pub fn st0_f32_bits(b: &[u8]) -> u32 {
        let m = u64::from_le_bytes(b[0..8].try_into().expect("eight bytes"));
        let se = u16::from_le_bytes(b[8..10].try_into().expect("two bytes"));
        let sign = u32::from(se >> 15) << 31;
        let exp = se & 0x7FFF;
        let frac = m & 0x7FFF_FFFF_FFFF_FFFF;
        if exp == 0x7FFF {
            if frac == 0 {
                return sign | 0x7F80_0000;
            }
            let payload = (frac >> 40) as u32;
            assert!(payload != 0, "a NaN keeps a payload in f32 bits");
            return sign | 0x7F80_0000 | payload;
        }
        if m == 0 {
            return sign;
        }
        let magnitude = m as f64 * 2f64.powi(i32::from(exp) - 16383 - 63);
        let value = if sign != 0 { -magnitude } else { magnitude };
        let f = value as f32;
        assert_eq!(f64::from(f), value, "the x87 value {b:02x?} is not an f32");
        f.to_bits()
    }

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }
}

use mercs2_engine::havok::TankProbe;

/// `0x454AD0`: the tank probe element ctor (`thiscall`, `ecx` = the probe, which the exe also returns in `eax`).
/// It writes `+0x40` and `+0x42` (words) and `+0x44` (a byte) to zero and nothing else: `MOV EAX,ECX`,
/// `XOR ECX,ECX`, three stores, `RET` (pops 0). The port's item is `TankProbe::default()` (`havok/tank.rs`), whose
/// `surface` ([`+0x40`, `+0x42`]) and `surface_flag` (`+0x44`) are the fields those three stores write.
///
/// Compared, bit for bit, over all 62 returned cases (the edge cases of the raw 128-byte buffer and seeded ones):
/// the three bytes the exe writes against the port's fields. Also checked, as the exe's own claim: every other
/// byte of the buffer comes back as it went in.
///
/// Not compared (the row is `tested-part`): `eax` is the probe pointer the harness passed in `ecx`; the port's item
/// has no pointer to return, so only that it is the same pool address in every case is checked. And the port's
/// `TankProbe::default()` zeroes every field of the probe, while the exe leaves the other bytes as the allocator
/// set them; those bytes are outside this function's work and are not compared.
#[test]
fn fn_00454ad0_probe_surface_zero() {
    let v = support::load(include_str!("fn_vectors/00454ad0.vec"), "0x00454ad0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 62);
    let rust = TankProbe::default();
    let mut pointer: Option<u32> = None;
    for c in ok {
        let input = &c.inputs[0];
        let out = &c.outputs[1];
        assert_eq!(input.len(), 0x80, "case {}: the probe is 0x80 bytes", c.index);
        assert_eq!(out.len(), 0x80, "case {}: the probe is 0x80 bytes", c.index);
        assert_eq!(&out[0x40..0x42], &rust.surface[0].to_le_bytes(), "case {}: +0x40", c.index);
        assert_eq!(&out[0x42..0x44], &rust.surface[1].to_le_bytes(), "case {}: +0x42", c.index);
        assert_eq!(out[0x44], rust.surface_flag, "case {}: +0x44", c.index);
        for i in (0..0x80).filter(|i| !(0x40..=0x44).contains(i)) {
            assert_eq!(out[i], input[i], "case {}: byte {i:#04x} is outside the three stores", c.index);
        }
        let eax = c.output_u32(0);
        assert_eq!(*pointer.get_or_insert(eax), eax, "case {}: the probe pointer is the same in every case", c.index);
    }
}

/// `0x520270`: the damage queue's subscribe (`SubscriberQueue::<Damage>::subscribe`). The exe reads the eight-bit
/// mask at `0x0119444C`, takes the lowest clear bit `k` (sets it in memory) and answers `~k`, or answers 0 when all
/// eight are set and leaves the mask alone. Compared over all 178 returned cases: the answer (`eax`) and the mask
/// byte after the call, against the port's own `subscribe` on a queue whose mask is the case's byte.
#[test]
fn fn_00520270_damage_subscribe() {
    use mercs2_engine::subscriber_queue::{Damage, SubscriberQueue};

    let v = support::load(include_str!("fn_vectors/00520270.vec"), "0x00520270");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 178);
    let mut answers = std::collections::BTreeSet::new();
    for c in ok {
        let mut queue = SubscriberQueue::<Damage> { mask: u16::from(c.inputs[0][0]), ..Default::default() };
        let handle = queue.subscribe();
        answers.insert(handle);
        assert_eq!(c.output_u32(0), handle, "case {}: the handle for mask {:#04x}", c.index, c.inputs[0][0]);
        assert_eq!(c.outputs[1][0], queue.mask as u8, "case {}: the mask byte for mask {:#04x}", c.index, c.inputs[0][0]);
    }
    assert_eq!(answers.len(), 9, "every answer is reached: the complements of bits 0..7 and the full mask's 0: {answers:08x?}");
}

/// `0x520AE0`: the link-event queue's subscribe (`SubscriberQueue::<Link>::subscribe`), the same loop over sixteen
/// bits of the word at `0x011CA564`. Compared over all 335 returned cases: the answer and the mask word after the
/// call, against the port. The exe also decrements two SecuROM words, `0x024F3743` (once) and `0x024F3749` (once per
/// bit the loop tests), and reloads each to `0x160` / `0x291` when it reaches zero (the arms `0x606104` / `0x655DEA`).
/// The port models no counters (`subscriber_queue.rs:25-27`: no queue state), so the two words are not compared
/// with the port. They are checked against a model read from the exe's disassembly, which is a check of the exe's
/// own bytes, not of the port.
#[test]
fn fn_00520ae0_link_subscribe() {
    use mercs2_engine::subscriber_queue::{Link, SubscriberQueue};

    let v = support::load(include_str!("fn_vectors/00520ae0.vec"), "0x00520ae0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 335);
    let mut answers = std::collections::BTreeSet::new();
    for c in ok {
        let mask_in = u16::from_le_bytes(c.inputs[0][0..2].try_into().expect("two bytes"));
        let mut queue = SubscriberQueue::<Link> { mask: mask_in, ..Default::default() };
        let handle = queue.subscribe();
        answers.insert(handle);
        assert_eq!(c.output_u32(0), handle, "case {}: the handle for mask {mask_in:#06x}", c.index);
        let mask_out = u16::from_le_bytes(c.outputs[1][0..2].try_into().expect("two bytes"));
        assert_eq!(mask_out, queue.mask, "case {}: the mask word for mask {mask_in:#06x}", c.index);
        // The exe's own counter behaviour, from its disassembly: `0x24F3743` is decremented once before the bit
        // loop; `0x24F3749` once per loop iteration (the loop's top, `0x520AFC`, runs for bits 0..=k, or 16 times for
        // the full mask). A decrement that reaches zero reloads the counter (`0x160` / `0x291`) and continues.
        let handle = c.output_u32(0);
        let iterations = if handle == 0 { 16 } else { (!handle) as usize + 1 };
        let mut c1 = u32::from_le_bytes(c.inputs[1][0..4].try_into().expect("four bytes"));
        let mut c2 = u32::from_le_bytes(c.inputs[2][0..4].try_into().expect("four bytes"));
        let step = |v: u32, reload: u32| if v == 1 { reload } else { v.wrapping_sub(1) };
        c1 = step(c1, 0x160);
        for _ in 0..iterations {
            c2 = step(c2, 0x291);
        }
        assert_eq!(u32::from_le_bytes(c.outputs[2][0..4].try_into().expect("four bytes")), c1, "case {}: counter 0x024F3743", c.index);
        assert_eq!(u32::from_le_bytes(c.outputs[3][0..4].try_into().expect("four bytes")), c2, "case {}: counter 0x024F3749", c.index);
    }
    assert_eq!(answers.len(), 17, "every answer is reached: the complements of bits 0..15 and the full mask's 0: {answers:08x?}");
}

/// `0x8DF470`: `body_mass`, the motion's mass from its inverse mass at `+0xCC`. The exe answers `+0.0` in `st0` when
/// the inverse mass compares equal to 0.0 (`fucom`: +0 and -0 both), else `1/x` in 53-bit precision rounded to a
/// float. The port's item is `camera::body_mass` (`camera.rs:650`), which does the same. Compared over all 95 returned
/// cases: the exe's `st0` decoded exactly to f32 bits against the port's answer, under the NaN rules in `support`.
#[test]
fn fn_008df470_body_mass() {
    use mercs2_engine::camera::body_mass;

    let v = support::load(include_str!("fn_vectors/008df470.vec"), "0x008df470");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 95);
    let (mut zeros, mut reciprocals, mut snan_rows) = (0, 0, 0);
    for c in ok {
        let inv_bits = u32::from_le_bytes(c.inputs[0][0xCC..0xD0].try_into().expect("four bytes"));
        let snan_row = support::is_snan_f32(inv_bits);
        snan_rows += usize::from(snan_row);
        let inv = f32::from_bits(inv_bits);
        if inv == 0.0 {
            zeros += 1;
        } else {
            reciprocals += 1;
        }
        let rust = body_mass(inv);
        let exe = support::st0_f32_bits(&c.outputs[0]);
        assert!(
            support::same_f32(exe, rust.to_bits(), snan_row),
            "case {} inverse mass {inv_bits:#010x}: exe {exe:#010x} rust {:#010x}",
            c.index,
            rust.to_bits()
        );
    }
    assert!(zeros > 0 && reciprocals > 0 && snan_rows > 0, "both answers and a signalling NaN reached: {zeros} {reciprocals} {snan_rows}");
}

/// `0x406700`: the link-event queue's unsubscribe (`SubscriberQueue::<Link>::unsubscribe`), entered at its top: `push
/// ebp`, the handle word through the pointer on the stack, the zero test, `ecx = !handle`, then the jump at `0x406710`
/// through `0x506833` (eax = `[0x245D81C]`, 1 in every capture) into the tail `0x406715`, the body the lane names. Compared
/// over every returned case: the handle word, the count, the mask, the counts, the first four slots (their floats under
/// the signalling-NaN rule of the lane brief) and the flags. The handles given are 0 or `!k` for `k` in 0..15, the ones an
/// unsubscribe is given; the port answers an error for others (`subscriber_queue.rs:284`), which the exe has no value for.
#[test]
fn fn_00406700_link_unsubscribe() {
    use mercs2_engine::subscriber_queue::{LinkEvent, LinkQueue};

    let v = support::load(include_str!("fn_vectors/00406700.vec"), "0x00406700");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 472);
    let word = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"));
    let short = |b: &[u8], o: usize| u16::from_le_bytes(b[o..o + 2].try_into().expect("two bytes"));
    let (mut zero_handles, mut snan_rows) = (0, 0);
    for c in ok {
        let link_in: &[u8] = &c.inputs[2];
        let flags_in: &[u8] = &c.inputs[3];
        let handle_in = word(&c.inputs[0], 0);
        assert_eq!(word(&c.inputs[1], 0), 1, "case {}: the word the prefix loads into eax", c.index);
        zero_handles += usize::from(handle_in == 0);
        let snan_row = (0..4).any(|i| (0..3).any(|p| support::is_snan_f32(word(link_in, 0x48 + 0x24 * i + 4 * p))));
        snan_rows += usize::from(snan_row);

        // The port's state from the exe's bytes: the count, the mask, the counts, the first four slots and flags.
        let mut q = LinkQueue { count: word(link_in, 0) as i32, mask: short(link_in, 4), ..Default::default() };
        for (j, p) in q.pending.iter_mut().enumerate() {
            *p = word(link_in, 8 + 4 * j) as i32;
        }
        for i in 0..4 {
            let base = 0x48 + 0x24 * i;
            let bytes: [u8; 0x24] = link_in[base..base + 0x24].try_into().expect("0x24 bytes");
            q.slots[i] = LinkEvent::from_bytes(&bytes);
            q.flags[i] = short(flags_in, 2 * i);
        }
        let mut handle = handle_in;
        q.unsubscribe(&mut handle).expect("a handle the subscribe answers, or 0");

        assert_eq!(word(&c.outputs[0], 0), handle, "case {}: the handle word", c.index);
        let link_out: &[u8] = &c.outputs[1];
        assert_eq!(word(link_out, 0) as i32, q.count, "case {}: the count", c.index);
        assert_eq!(short(link_out, 4), q.mask, "case {}: the mask", c.index);
        for (j, p) in q.pending.iter().enumerate() {
            assert_eq!(word(link_out, 8 + 4 * j) as i32, *p, "case {}: counts[{j}]", c.index);
        }
        for i in 0..4 {
            let base = 0x48 + 0x24 * i;
            let port = q.slots[i].to_bytes();
            for w in 0..9 {
                let exe = word(link_out, base + 4 * w);
                let rust = word(&port, 4 * w);
                let same = if w < 3 { support::same_f32(exe, rust, snan_row) } else { exe == rust };
                assert!(same, "case {}: slot {i} word {w}: exe {exe:#010x} rust {rust:#010x}", c.index);
            }
        }
        let flags_out: &[u8] = &c.outputs[2];
        for (i, f) in q.flags.iter().take(4).enumerate() {
            assert_eq!(short(flags_out, 2 * i), *f, "case {}: flag {i}", c.index);
        }
    }
    assert!(zero_handles > 0 && snan_rows > 0, "the zero handle and a signalling NaN reached: {zero_handles} {snan_rows}");
}

/// `0x407310`: the transition queue's compactor (`SubscriberQueue::<Transition>::compact`): the slots whose flag is not 0
/// move down in order, each with its flag byte, and the count becomes the number kept. Compared over every returned
/// case: the count, the first four slots (their 0x18 bytes) and their flags. The move is a plain copy of the slot's
/// bytes, so no NaN rule applies.
#[test]
fn fn_00407310_transition_compact() {
    use mercs2_engine::subscriber_queue::{StateTransition, SubscriberQueue, Transition};

    let v = support::load(include_str!("fn_vectors/00407310.vec"), "0x00407310");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 276);
    let word = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"));
    for c in ok {
        let count_in = word(&c.inputs[0], 0) as i32;
        let flags_in: &[u8] = &c.inputs[1];
        let slots_in: &[u8] = &c.inputs[2];
        // The port's state from the exe's bytes: the count, the first four slots and their flags.
        let mut q = SubscriberQueue::<Transition> { count: count_in, ..Default::default() };
        for i in 0..4 {
            q.flags[i] = u16::from(flags_in[i]);
            let bytes: [u8; 0x18] = slots_in[0x18 * i..0x18 * i + 0x18].try_into().expect("0x18 bytes");
            q.slots[i] = StateTransition::from_bytes(&bytes);
        }
        q.compact();

        assert_eq!(word(&c.outputs[0], 0) as i32, q.count, "case {}: the count", c.index);
        let slots_out: &[u8] = &c.outputs[1];
        for i in 0..4 {
            let port = q.slots[i].to_bytes();
            assert_eq!(&slots_out[0x18 * i..0x18 * i + 0x18], &port[..], "case {}: slot {i}", c.index);
        }
        let flags_out: &[u8] = &c.outputs[2];
        for (i, f) in q.flags.iter().take(4).enumerate() {
            assert_eq!(u16::from(flags_out[i]), *f, "case {}: flag {i}", c.index);
        }
    }
}

/// `0x407270`: the link-event queue's compactor (`SubscriberQueue::<Link>::compact`): the slots whose flag is not 0 move
/// down in order, each with its floats, words and the bytes `+0x20` / `+0x21`, and the count becomes the number kept.
/// Compared over every returned case: the count, the first four slots' 0x24 bytes (their position floats under the
/// signalling-NaN rule of the lane brief: the emulator's `fld` keeps a signalling NaN, the processor quiets it) and the
/// flags.
#[test]
fn fn_00407270_link_compact() {
    use mercs2_engine::subscriber_queue::{LinkEvent, LinkQueue};

    let v = support::load(include_str!("fn_vectors/00407270.vec"), "0x00407270");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 429);
    let word = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().expect("four bytes"));
    let short = |b: &[u8], o: usize| u16::from_le_bytes(b[o..o + 2].try_into().expect("two bytes"));
    let mut snan_rows = 0;
    for c in ok {
        let count_in = word(&c.inputs[0], 0) as i32;
        let flags_in: &[u8] = &c.inputs[1];
        let slots_in: &[u8] = &c.inputs[2];
        let snan_row = (0..4).any(|i| (0..3).any(|p| support::is_snan_f32(word(slots_in, 0x24 * i + 4 * p))));
        snan_rows += usize::from(snan_row);

        // The port's state from the exe's bytes: the count, the first four slots and their flags.
        let mut q = LinkQueue { count: count_in, ..Default::default() };
        for i in 0..4 {
            q.flags[i] = short(flags_in, 2 * i);
            let bytes: [u8; 0x24] = slots_in[0x24 * i..0x24 * i + 0x24].try_into().expect("0x24 bytes");
            q.slots[i] = LinkEvent::from_bytes(&bytes);
        }
        q.compact();

        assert_eq!(word(&c.outputs[0], 0) as i32, q.count, "case {}: the count", c.index);
        let slots_out: &[u8] = &c.outputs[1];
        for i in 0..4 {
            let port = q.slots[i].to_bytes();
            for w in 0..9 {
                let exe = word(slots_out, 0x24 * i + 4 * w);
                let rust = word(&port, 4 * w);
                let same = if w < 3 { support::same_f32(exe, rust, snan_row) } else { exe == rust };
                assert!(same, "case {}: slot {i} word {w}: exe {exe:#010x} rust {rust:#010x}", c.index);
            }
            assert_eq!(&slots_out[0x24 * i + 0x20..0x24 * i + 0x24], &port[0x20..0x24], "case {}: slot {i} bytes 0x20..0x23", c.index);
        }
        let flags_out: &[u8] = &c.outputs[2];
        for (i, f) in q.flags.iter().take(4).enumerate() {
            assert_eq!(short(flags_out, 2 * i), *f, "case {}: flag {i}", c.index);
        }
    }
    assert!(snan_rows > 0, "a signalling NaN reached the copy: {snan_rows}");
}

/// `0x4A45E0`: the gradient table's byte lerp (`GradientTable::lerp`, `atmosphere.rs:136`). The exe reads `X` through
/// `eax` and `Y` from the stack, and writes each byte to its output buffer as `(X - Y) * t + Y` in float32, clamped to
/// [0, 1] and times 255, truncated. The port's `lerp(from, to, t)` is `(to - from) * t + from`, so `from` is the exe's `Y`
/// and `to` its `X`. Compared over every returned case, the whole 1024-byte output. Both input buffers are raw bytes (all
/// 0x00, all 0xFF, seeded random), so every case runs 1024 byte pairs; `t` is random over [-2, 2] with edge values. The
/// outputs reach both clamps (bytes 0 and 255), the middle, and a NaN `t`.
#[test]
fn fn_004a45e0_gradient_lerp() {
    use mercs2_formats::atmosphere::GradientTable;

    let v = support::load(include_str!("fn_vectors/004a45e0.vec"), "0x004a45e0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 64);
    let (mut low, mut high, mut middle, mut nans) = (0, 0, 0, 0);
    for c in ok {
        let x: [u8; 1024] = c.inputs[0][..].try_into().expect("1024 bytes");
        let y: [u8; 1024] = c.inputs[2][..].try_into().expect("1024 bytes");
        let t = f32::from_bits(u32::from_le_bytes(c.inputs[3][0..4].try_into().expect("four bytes")));
        nans += usize::from(t.is_nan());
        let from = GradientTable(y);
        let to = GradientTable(x);
        let rust = GradientTable::lerp(&from, &to, t);
        assert_eq!(&rust.0[..], &c.outputs[0][..], "case {}: t {t:?}", c.index);
        for &b in &c.outputs[0] {
            match b {
                0 => low += 1,
                255 => high += 1,
                _ => middle += 1,
            }
        }
    }
    assert!(low > 0 && high > 0 && middle > 0 && nans > 0, "both clamps, the middle and a NaN t reached: {low} {high} {middle} {nans}");
}

// OPEN 0x008247D0: `game_world::pose_record_matrix` against the exe, over `fn_vectors/008247d0.yaml` / `.vec` (173 rows, all
// returned; the harness ran D3DX's own code from the dump: `--dump <mid-mission dump>`, `libraries: [d3dx9_36.dll]`). Inputs:
// `inputs[1]` is the 0x20-byte record (position f32 x3 at +0, quaternion f32 x4 at +0x10), `outputs[1]` the 16 matrix floats.
// The test (build `mercs2_core::PoseRecord { pos, quat }`, call `pose_record_matrix`, compare the 16 words under the lane's two
// NaN rules) passes on 169 rows and FAILS on rows 114, 121, 124 and 170 (elements 0..10 differ by 1 to 11 ulps, a few small
// elements by more). Cause: `mercs2_core::d3dx::quaternion_normalize` (d3dx.rs:203) takes the reciprocal square root as the
// correctly rounded f64 root cast to f32; the exe's D3DXQuaternionNormalize takes RSQRTSS, which the harness's emulator
// evaluates as `1.0f32 / s.sqrt()` in f32 (a rounded f32 root, then a rounded f32 divide). Reproduced outside the crate:
// with `r = f32(1) / f32(sqrt(s2))` in that function, all 173 rows agree bit for bit (rows 114, 121, 124, 170 included).
// Main orders the change in `quaternion_normalize`; then the test is restored from the description above.
