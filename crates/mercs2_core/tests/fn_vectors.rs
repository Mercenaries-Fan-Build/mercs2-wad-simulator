//! The crate's small exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the
//! function's work, and compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod fn_vectors_support;

use fn_vectors_support::{load, returned, word};
use mercs2_core::timestep::Time;
use mercs2_formats::fn_vectors::End;

/// `0x4F5BC0`, the timer's vtable `+0x14`: the sim time restarts at +0.0 and the timer runs. The exe reads only `ecx`
/// (the timer), writes `[ecx+0x18]` and sets `[0x1175D2A]` to 1.
#[test]
fn fn_004f5bc0_timer_start() {
    let v = load(include_str!("fn_vectors/004f5bc0.vec"), "0x004f5bc0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (55, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let mut t = Time::default();
        t.elapsed = f32::from_bits(word(inp, 0x18));
        t.start();
        assert_eq!(t.elapsed.to_bits(), word(out, 0x18), "case {} elapsed", c.index);
        assert_eq!(u8::from(t.running), c.outputs[1][0], "case {} [0x1175D2A]", c.index);
        // the exe writes nothing else of the timer object
        assert_eq!(out[..0x18], inp[..0x18], "case {} bytes before +0x18", c.index);
        assert_eq!(out[0x1C..], inp[0x1C..], "case {} bytes after +0x1C", c.index);
    }
}

/// `0x9EE780` (`_ftol2_sse`, the SSE2 path with `[0x19F9000]` = 1): the double on the x87 stack truncated to an
/// integer, `cvttsd2si`, the integer indefinite `0x80000000` for NaN, infinity and anything outside the `i32` range.
#[test]
fn fn_009ee780_ftol2_sse() {
    let v = load(include_str!("fn_vectors/009ee780.vec"), "0x009ee780");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (124, 0));
    for c in ok {
        let x = c.input_f64(0);
        assert_eq!(mercs2_core::x86::cvttsd2si(x) as u32, c.output_u32(0), "case {} x {x}", c.index);
    }
}

/// `0x407040`, the entity command queue's subscribe: the lowest clear bit of the subscribed byte `[0x1241264]` is
/// taken and the byte gets it; the exe returns the bit's index complemented (`~index`), or 0 when all eight are taken.
/// The port's [`BroadcastQueue::subscribe`] returns the index as a [`Channel`]; the complement is the exe's handle
/// encoding (`broadcast.rs`, the `Channel` doc), applied here to the port's answer.
#[test]
fn fn_00407040_subscribe() {
    use mercs2_core::broadcast::{BroadcastQueue, Channel};
    let v = load(include_str!("fn_vectors/00407040.vec"), "0x00407040");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (256, 0));
    let masks: std::collections::BTreeSet<u8> = ok.iter().map(|c| c.inputs[0][0]).collect();
    assert_eq!(masks.len(), 256, "the cases cover every mask byte");
    for c in ok {
        let mask = c.inputs[0][0];
        let mut q = BroadcastQueue::<u32, u8>::from_state(Vec::new(), mask, vec![0; 8]).expect("eight channels");
        let want = q.subscribe().map_or(0, |Channel(i)| !i);
        assert_eq!(c.output_u32(0), want, "case {} mask {mask:#x}", c.index);
        assert_eq!(c.outputs[1][0], q.subscribed(), "case {} [0x1241264]", c.index);
    }
}

/// `0x4F4190`, the weapon event queue's subscribe (`broadcast.rs:10`): the walk of `0x407040` on the u16 subscribed mask at
/// `0x127194C`, sixteen channels, the answer `~index` (0 when all sixteen are taken).
#[test]
fn fn_004f4190_subscribe_u16() {
    use mercs2_core::broadcast::{BroadcastQueue, Channel};
    let v = load(include_str!("fn_vectors/004f4190.vec"), "0x004f4190");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (341, 0));
    for c in ok {
        let mask = u16::from_le_bytes([c.inputs[0][0], c.inputs[0][1]]);
        let mut q = BroadcastQueue::<u32, u16>::from_state(Vec::new(), mask, vec![0; 16]).expect("sixteen channels");
        let want = q.subscribe().map_or(0, |Channel(i)| !i);
        assert_eq!(c.output_u32(0), want, "case {} mask {mask:#x}", c.index);
        assert_eq!(u16::from_le_bytes([c.outputs[1][0], c.outputs[1][1]]), q.subscribed(), "case {} [0x127194C]", c.index);
    }
}

/// `0x648CB0`, `KeyIndex::place`: the first empty bucket from the key's home, `(mult · key) mod buckets` probing forward
/// with wrap-around, takes the dense row. The one fault row is buckets 0 (the exe's divide fault), outside the port's
/// domain: a relation's table is never empty. The index is not written; the table beyond the buckets is not written.
#[test]
fn fn_00648cb0_place() {
    use mercs2_core::physical_link::KeyIndex;
    let v = load(include_str!("fn_vectors/00648cb0.vec"), "0x00648cb0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (18, 1));
    let faulted: Vec<u32> = v.cases.iter().filter(|c| c.end == End::Fault).map(|c| word(&c.inputs[0], 8)).collect();
    assert_eq!(faulted, [0]);
    for c in ok {
        let buckets = word(&c.inputs[0], 8) as usize;
        let (key, dense) = (word(&c.inputs[2], 0), word(&c.inputs[3], 0) as i32);
        let table_in = &c.inputs[1];
        let slots: Vec<i32> = (0..buckets).map(|i| word(table_in, 4 * i) as i32).collect();
        let mut index = KeyIndex::from_state(Vec::new(), slots);
        index.place(key, dense as usize);
        for (i, want) in index.slots().iter().enumerate() {
            assert_eq!(*want as u32, word(&c.outputs[1], 4 * i), "case {} bucket {i}", c.index);
        }
        assert_eq!(c.outputs[1][4 * buckets..], table_in[4 * buckets..], "case {} the table past the buckets", c.index);
        assert_eq!(c.outputs[0], c.inputs[0], "case {} the index is unchanged", c.index);
    }
}
