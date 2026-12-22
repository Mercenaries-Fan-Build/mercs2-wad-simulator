//! The lane w1_55_core's exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the
//! function's work, and compares every captured output bit for bit.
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

use mercs2_core::timestep::FrameRate;

/// The framerate settings a `most_steps` case gives: the globals its spec sets, in the spec's argument order
/// (`nw`, `nmode`, `mode`, `smin`, `smax`, `nsmin`, `nsmax`). The other settings are the defaults, which the body never reads.
fn frame_rate_of(c: &mercs2_formats::fn_vectors::Case) -> FrameRate {
    FrameRate {
        mode: c.input_u32(2) as i32,
        net_mode: c.input_u32(1) as i32,
        min_steps: c.input_u32(3) as i32,
        max_steps: c.input_u32(4) as i32,
        net_min_steps: c.input_u32(5) as i32,
        net_max_steps: c.input_u32(6) as i32,
        ..FrameRate::default()
    }
}

/// `0x4F54B0`, `FrameRate::most_steps`: no arguments; it reads `[0xDFBD75]` (networked), then the mode (`[0x1751870]`
/// networked, `[0x175186C]` otherwise) and, for modes 1 and 2, the most steps (`[0x1751884]` / `[0x175187C]`); any other
/// mode gives 1. The body is a SecuROM slot (`jmp [0x0245A2C4]` to the thunk at `0x024E3C50`), run here as the exe has it.
/// The 40 cases reach both arms of the networked test and each arm of the mode match (1|2 while networked, 1|2, and the
/// default 1), with mode values 0, 1, 2, 3 and -1 and net modes 0, 1, 2, 5.
#[test]
fn fn_004f54b0_most_steps() {
    let v = support::load(include_str!("fn_vectors/004f54b0.vec"), "0x004f54b0");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (40, 0));
    for c in ok {
        let nw = c.inputs[0][0] != 0;
        assert_eq!(frame_rate_of(c).most_steps(nw) as u32, c.output_u32(0), "case {}", c.index);
    }
}

/// `0x024E3C50`, the 26-byte thunk the slot at `0x0245A2C4` points to: `push` three words, `pushfd`, `sub [esp+4]`, `popfd`,
/// `ret`, which enters the SecuROM VM body (`0x01AB0F10`, not a static function). Run as its own entry with the same
/// globals, the VM returns the same steps as the body `0x4F54B0` above, so the port's `most_steps` answers for this entry.
#[test]
fn fn_024e3c50_most_steps_entry() {
    let v = support::load(include_str!("fn_vectors/024e3c50.vec"), "0x024e3c50");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (40, 0));
    for c in ok {
        let nw = c.inputs[0][0] != 0;
        assert_eq!(frame_rate_of(c).most_steps(nw) as u32, c.output_u32(0), "case {}", c.index);
    }
}

/// `0x0290A000`, `FrameRate::fewest_steps` (the body the slot `0x4F54F0` jumps to through `0x245E7BC`, census row): no
/// arguments; it reads `[0xDFBD75]` (networked) and the mode (`[0x1751870]` while networked, `[0x175186C]` otherwise); for
/// mode 2 or the global `[0x245FD94]` it answers `[0x1751880]` (networked) or `[0x1751878]`; any other mode gives 1. The
/// global is 1 in every case (its only writer is `0x24E81B0`, a store of 1), so the port's `1 | 2` arm is the exe's.
/// The 40 cases reach every arm: networked or not, the mode-2 arm, the `[0x245FD94]` arm (mode 1) and the default arm.
#[test]
fn fn_0290a000_fewest_steps() {
    let v = support::load(include_str!("fn_vectors/0290a000.vec"), "0x0290a000");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (40, 0));
    for c in ok {
        assert_eq!(c.input_u32(5), 1, "case {} [0x245FD94] is the value its writer stores", c.index);
        let nw = c.inputs[0][0] != 0;
        let f = FrameRate {
            mode: c.input_u32(2) as i32,
            net_mode: c.input_u32(1) as i32,
            min_steps: c.input_u32(3) as i32,
            net_min_steps: c.input_u32(4) as i32,
            ..FrameRate::default()
        };
        assert_eq!(f.fewest_steps(nw) as u32, c.output_u32(0), "case {}", c.index);
    }
}

/// `0x4F5BD0`, `Time::stop` (the timer vtable `+0x18`), PARTIAL: only the branch where the controller pointer at timer
/// `+0x28` is null. The port has no controller, so the exe's other branch (a non-null `+0x28`: the call to `0x4F5960`
/// and the write of `+0x28` = 0) is not covered and the function stays open. Here `running` (`[0x1175D2A]`) must come back
/// clear whatever it was, and the exe writes nothing else of the timer object (the object's bytes come back as they went in).
#[test]
fn fn_004f5bd0_stop_null_controller() {
    use mercs2_core::timestep::Time;
    let v = support::load(include_str!("fn_vectors/004f5bd0.vec"), "0x004f5bd0");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (107, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        assert_eq!(out, inp, "case {} the exe writes nothing of the timer object on the null branch", c.index);
        let mut t = Time { running: c.inputs[1][0] != 0, ..Time::default() };
        t.stop();
        assert_eq!(u8::from(t.running), c.outputs[1][0], "case {} [0x1175D2A]", c.index);
    }
}

/// `0x4F53B0`, `FrameRate::preset` (stdcall, one stack argument `n`): the defaults from `0x4F4AA0`, then the jump table on
/// `n - 1` (cases 1..7; any other `n` leaves the defaults). The capture is the 0x30 bytes from `[0x175186C]`, and each field
/// the port holds is compared with the word the exe wrote at its address: mode `+0x00`, net mode `+0x04`, rate `+0x08`,
/// fewest and most steps `+0x0C`/`+0x10`, the same while networked `+0x14`/`+0x18`, the margins `+0x1C`/`+0x20`, the waits
/// `+0x24`/`+0x28`, and the bytes `+0x2C` (`b898`), `+0x2D` (`no_wait`), `+0x2E` (`strict`). The 15 cases are the eight
/// presets and their neighbours plus the generated edge values.
#[test]
fn fn_004f53b0_preset() {
    let v = support::load(include_str!("fn_vectors/004f53b0.vec"), "0x004f53b0");
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (15, 0));
    for c in ok {
        let f = FrameRate::preset(c.input_u32(0) as i32);
        let out = &c.outputs[0];
        assert_eq!(out.len(), 0x30, "case {} the capture is 48 bytes", c.index);
        let word = |o: usize| u32::from_le_bytes([out[o], out[o + 1], out[o + 2], out[o + 3]]);
        let float = |o: usize| f32::from_bits(word(o));
        assert_eq!(word(0x00) as i32, f.mode, "case {} [0x175186C]", c.index);
        assert_eq!(word(0x04) as i32, f.net_mode, "case {} [0x1751870]", c.index);
        assert_eq!(float(0x08).to_bits(), f.rate.to_bits(), "case {} [0x1751874]", c.index);
        assert_eq!(word(0x0C) as i32, f.min_steps, "case {} [0x1751878]", c.index);
        assert_eq!(word(0x10) as i32, f.max_steps, "case {} [0x175187C]", c.index);
        assert_eq!(word(0x14) as i32, f.net_min_steps, "case {} [0x1751880]", c.index);
        assert_eq!(word(0x18) as i32, f.net_max_steps, "case {} [0x1751884]", c.index);
        assert_eq!(float(0x1C).to_bits(), f.margin_up.to_bits(), "case {} [0x1751888]", c.index);
        assert_eq!(float(0x20).to_bits(), f.margin_down.to_bits(), "case {} [0x175188C]", c.index);
        assert_eq!(float(0x24).to_bits(), f.wait_down.to_bits(), "case {} [0x1751890]", c.index);
        assert_eq!(float(0x28).to_bits(), f.wait_up.to_bits(), "case {} [0x1751894]", c.index);
        assert_eq!(out[0x2C] != 0, f.b898, "case {} [0x1751898]", c.index);
        assert_eq!(out[0x2D] != 0, f.no_wait, "case {} [0x1751899]", c.index);
        assert_eq!(out[0x2E] != 0, f.strict, "case {} [0x175189A]", c.index);
    }
}
