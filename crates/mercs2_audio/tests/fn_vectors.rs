//! The crate's small exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the
//! function's work, and compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod fn_vectors_support;

use fn_vectors_support::{load, returned, word};

/// `0x83F670`, `Biquad::set_param`: parameter 0 writes the cutoff from the nyquist (`this+0x14`), parameter 1 the
/// resonance term `q` (`this+0xC`), both set the stale byte (`this+0x144`) to 1; any other parameter writes nothing. The
/// port's [`Biquad::set_param`] (`filter.rs`) runs on a biquad whose cutoff, q, nyquist and stale byte are the exe's
/// input; the whole object is compared: the cutoff, q and stale byte as the port holds them, every other byte as the
/// exe left it.
#[test]
fn fn_0083f670_set_param() {
    use mercs2_audio::filter::Biquad;
    let v = load(include_str!("fn_vectors/0083f670.vec"), "0x0083f670");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (292, 0));
    let (mut cutoff_rows, mut q_rows, mut none_rows) = (0, 0, 0);
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let param = word(&c.inputs[1], 0);
        let level = f32::from_bits(word(&c.inputs[2], 0));
        let mut f = Biquad::new();
        f.set_state_for_test(
            f32::from_bits(word(inp, 0x8)),
            f32::from_bits(word(inp, 0xC)),
            f32::from_bits(word(inp, 0x14)),
            inp[0x144],
        );
        f.set_param(param, level);
        let (cutoff, q) = f.params();
        let mut want = inp.to_vec();
        want[0x8..0xC].copy_from_slice(&cutoff.to_bits().to_le_bytes());
        want[0xC..0x10].copy_from_slice(&q.to_bits().to_le_bytes());
        want[0x144] = f.stale_byte();
        assert_eq!(out, &want, "case {} param {param} v {level:?}", c.index);
        match param {
            0 => cutoff_rows += 1,
            1 => q_rows += 1,
            _ => none_rows += 1,
        }
    }
    assert!(cutoff_rows > 0 && q_rows > 0 && none_rows > 0, "every branch: {cutoff_rows} cutoff, {q_rows} q, {none_rows} none");
}

/// `0x6042E0`, the car's `stalled` (slot `+0x8`): in the water (`submerged` at `+0x2C` above 0.0) with the wheels off the
/// ground (`airborne` at `+0x64` equal to 1.0; an unordered compare answers 0). The port's [`CarEngine::stalled`]
/// (`vehicle_engine.rs`) is checked against every row; the rows give both answers.
#[test]
fn fn_006042e0_stalled() {
    use mercs2_audio::vehicle_engine::CarEngine;
    let v = load(include_str!("fn_vectors/006042e0.vec"), "0x006042e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (252, 0));
    let (mut yes, mut no) = (0, 0);
    for c in ok {
        let inp = &c.inputs[0];
        let mut car = CarEngine::default();
        car.submerged = f32::from_bits(word(inp, 0x2C));
        car.airborne = f32::from_bits(word(inp, 0x64));
        let want = u32::from(car.stalled());
        assert_eq!(c.output_u32(0), want, "case {} submerged {:?} airborne {:?}", c.index, car.submerged, car.airborne);
        if want == 1 {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(yes > 0 && no > 0, "the rows give both answers: {yes} yes, {no} no");
}

/// `0x83F860`, the automation oscillator (`automation.rs`): a nonzero low byte of `mode` gives 1.0; otherwise
/// `table × depth + 1.0` at the table index the phase gives. The port's [`oscillator`] is called on each row's record
/// fields and time; an invalid operation's NaN takes the exe's sign (`fpu.rs`). Both kinds of row are checked.
#[test]
fn fn_0083f860_oscillator() {
    use mercs2_audio::automation::oscillator;
    let v = load(include_str!("fn_vectors/0083f860.vec"), "0x0083f860");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (281, 0));
    let (mut flat, mut wave) = (0, 0);
    for c in ok {
        let inp = &c.inputs[0];
        let mode = u32::from(inp[0x8]);
        let start = f32::from_bits(word(inp, 0x4));
        let period = f32::from_bits(word(inp, 0x14));
        let depth = f32::from_bits(word(inp, 0x18));
        let t = f32::from_bits(word(&c.inputs[1], 0));
        let want = oscillator(t, start, mode, period, depth);
        assert_eq!(
            c.output_u32(0),
            want.to_bits(),
            "case {} t {t:?} start {start:?} period {period:?} depth {depth:?} mode {mode}",
            c.index
        );
        if mode & 0xFF != 0 {
            flat += 1;
        } else {
            wave += 1;
        }
    }
    assert!(flat > 0 && wave > 0, "both branches: {flat} flat, {wave} wave");
}

/// `0x834A80`, the generator's draw (`select.rs:4`): the port's [`PalRng`] is `mercs2_core::random::Lcg`, and the draw in
/// `[0, 1)` and the state it leaves at `[0xDFCD1C]` are compared with the exe's for every row. The spec and vectors are the
/// same files `mercs2_core` checks (`tests/fn_vectors/00834a80.*`); the port reaches the generator through this crate.
#[test]
fn fn_00834a80_unit_draw() {
    use mercs2_audio::select::PalRng;
    let v = load(include_str!("fn_vectors/00834a80.vec"), "0x00834a80");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (202, 0));
    for c in ok {
        let mut g = PalRng::new(word(&c.inputs[0], 0));
        let drawn = g.next_unit();
        assert_eq!(c.output_u32(0), drawn.to_bits(), "case {} draw", c.index);
        assert_eq!(word(&c.outputs[1], 0), g.state, "case {} [0xDFCD1C]", c.index);
    }
}

/// `0x6041B0`, the car's and the boat's `may_stop` (slot `+0x4`): whether the constant `0.05` at `0xB98748` is above the
/// speed at `[ecx+8]`. The port's [`CarEngine::may_stop`] and [`BoatEngine::may_stop`] (`vehicle_engine.rs`) are the same
/// test; both are checked against every row. The rows give both answers.
#[test]
fn fn_006041b0_may_stop() {
    use mercs2_audio::vehicle_engine::{BoatEngine, CarEngine};
    let v = load(include_str!("fn_vectors/006041b0.vec"), "0x006041b0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (219, 0));
    let (mut yes, mut no) = (0, 0);
    for c in ok {
        let speed = f32::from_bits(word(&c.inputs[0], 8));
        let mut car = CarEngine::default();
        car.speed = speed;
        let mut boat = BoatEngine::default();
        boat.speed = speed;
        let want = u32::from(car.may_stop());
        assert_eq!(c.output_u32(0), want, "case {} speed {speed:?}", c.index);
        assert_eq!(u32::from(boat.may_stop()), want, "case {} boat speed {speed:?}", c.index);
        if want == 1 {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(yes > 0 && no > 0, "the rows give both answers: {yes} yes, {no} no");
}
