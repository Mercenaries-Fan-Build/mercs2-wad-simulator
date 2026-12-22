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
