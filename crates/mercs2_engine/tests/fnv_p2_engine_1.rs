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
        let mut queue: SubscriberQueue<Damage> = SubscriberQueue::default();
        queue.mask = u16::from(c.inputs[0][0]);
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
        let mut queue: SubscriberQueue<Link> = SubscriberQueue::default();
        queue.mask = mask_in;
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
