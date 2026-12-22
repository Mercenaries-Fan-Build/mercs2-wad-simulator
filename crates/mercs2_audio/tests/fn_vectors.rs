//! The crate's small exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the
//! function's work, and compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod fn_vectors_support;

use fn_vectors_support::{load, returned, word};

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
