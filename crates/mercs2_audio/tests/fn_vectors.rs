//! The crate's small exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the
//! function's work, and compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod fn_vectors_support;

use fn_vectors_support::{host_default_nan, load, quiet_if, returned, snan_row, word};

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
        want[0x8..0xC].copy_from_slice(&host_default_nan(word(out, 0x8), cutoff.to_bits()).to_le_bytes());
        want[0xC..0x10].copy_from_slice(&host_default_nan(word(out, 0xC), q.to_bits()).to_le_bytes());
        want[0x144] = f.stale_byte();
        // Signalling-NaN rule: on a row with a signalling-NaN float input, the float outputs (cutoff, q) are quieted on both sides.
        let snan = snan_row(&[word(inp, 0x8), word(inp, 0xC), word(inp, 0x14), word(&c.inputs[2], 0)]);
        let fix = |buf: &[u8]| {
            let mut b = buf.to_vec();
            for off in [0x8usize, 0xC] {
                let quieted = quiet_if(snan, word(&b, off));
                b[off..off + 4].copy_from_slice(&quieted.to_le_bytes());
            }
            b
        };
        assert_eq!(fix(&out[..]), fix(&want[..]), "case {} param {param} v {level:?}", c.index);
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
        let car = CarEngine {
            submerged: f32::from_bits(word(inp, 0x2C)),
            airborne: f32::from_bits(word(inp, 0x64)),
            ..CarEngine::default()
        };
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
        let snan = snan_row(&[t.to_bits(), start.to_bits(), period.to_bits(), depth.to_bits()]);
        assert_eq!(
            quiet_if(snan, c.output_u32(0)),
            quiet_if(snan, host_default_nan(c.output_u32(0), want.to_bits())),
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

/// `0x83C610`, the cue table's binary search (`sounddb.rs`): the port's [`binary_search`] runs on the 12-byte entries the
/// object at `0x00DF0100` holds (read from the `mem:` capture, which the search does not write). The exe returns the
/// address of the entry's value word, `object + off + 12·i + 4`, or 0; the test maps that back to the entry.
#[test]
fn fn_0083c610_binary_search() {
    use mercs2_audio::sounddb::{binary_search, CueEntry};
    const OBJ: u32 = 0x00DF_0100;
    let v = load(include_str!("fn_vectors/0083c610.vec"), "0x0083c610");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (21, 0));
    let (mut found, mut missing) = (0, 0);
    for c in ok {
        // Inputs in argument order: span, the object global, the key (globals are listed among the inputs).
        assert_eq!(c.inputs.len(), 3, "case {}: span, obj, key", c.index);
        let table = &c.outputs[1];
        let count = usize::from(u16::from_le_bytes([table[8], table[9]]));
        let off = word(table, 0x10) as usize;
        let entries: Vec<CueEntry> = (0..count).map(|i| CueEntry::routed(word(table, off + 12 * i), 0, 0)).collect();
        let key = word(&c.inputs[2], 0);
        let want = match binary_search(&entries, key) {
            Some(i) => {
                found += 1;
                OBJ + off as u32 + 12 * i as u32 + 4
            }
            None => {
                missing += 1;
                0
            }
        };
        assert_eq!(c.output_u32(0), want, "case {} key {key:#x} count {count}", c.index);
    }
    assert!(found > 0 && missing > 0, "both answers: {found} found, {missing} missing");
}

/// `0x83C760`, the cue hash index's lookup (`sounddb.rs`): the port's [`HashIndex`] is built from the slot words the exe's
/// object holds (count, keys, cue indexes, all read from the `mem:` captures). The port's [`HashIndex::find`] gives the cue
/// index; the exe returns `values + 2·slot` for a found key (the test reads the cue word there and compares) and
/// `object + 0x10` for none. A count of zero or less finds nothing.
#[test]
fn fn_0083c760_hash_find() {
    use mercs2_audio::sounddb::HashIndex;
    const VALUES: u32 = 0x00DF_0200;
    const OBJ_NONE: u32 = 0x00DF_0110;
    let v = load(include_str!("fn_vectors/0083c760.vec"), "0x0083c760");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (14, 0));
    let (mut found, mut missing) = (0, 0);
    for c in ok {
        // Inputs in argument order: index, the object, the values, the keys (globals), the key.
        assert_eq!(c.inputs.len(), 5, "case {}: index, obj, table, slots, key", c.index);
        let (obj, values, keys_mem) = (&c.outputs[1], &c.outputs[2], &c.outputs[3]);
        let count = word(obj, 0) as i32;
        let slots = usize::try_from(count).unwrap_or(0);
        let key = word(&c.inputs[4], 0);
        let keys: Vec<u32> = (0..slots).map(|i| word(keys_mem, 4 * i)).collect();
        let cue: Vec<u16> = (0..slots).map(|i| u16::from_le_bytes([values[2 * i], values[2 * i + 1]])).collect();
        let index = HashIndex::from_slots(keys, cue.clone());
        let eax = c.output_u32(0);
        match index.find(key) {
            Some(cue_index) => {
                found += 1;
                let at = eax.wrapping_sub(VALUES) as usize;
                assert!(at.is_multiple_of(2) && at / 2 < slots, "case {} key {key:#x}: the exe's pointer {eax:#x} is outside the slots", c.index);
                assert_eq!(cue[at / 2], cue_index, "case {} key {key:#x}: the cue word at the exe's slot", c.index);
            }
            None => {
                missing += 1;
                assert_eq!(eax, OBJ_NONE, "case {} key {key:#x} count {count}: the exe finds it", c.index);
            }
        }
    }
    assert!(found > 0 && missing > 0, "both answers: {found} found, {missing} missing");
}

/// `0x83F7E0`, the automation curve (`automation.rs`): the port's [`curve`] takes the record's points, the exe reads them
/// from the record: the count at `+0x8` and the points at `+0x10` offset. Each row's points are read from the record
/// exactly as the exe reads them. The spec generates only rows whose reads lie inside the 0xC0-byte record (count 0..16,
/// offset 0x20), and the test asserts it: every row returned and is inside the record, none is skipped. A row where the
/// port returns `PastLastPoint` is one where the exe reads the word after the last point; that is checked against the exe's
/// own search.
#[test]
fn fn_0083f7e0_curve() {
    use mercs2_audio::automation::{curve, AutomationError};
    let v = load(include_str!("fn_vectors/0083f7e0.vec"), "0x0083f7e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (310, 0));
    let (mut compared, mut past_end) = (0, 0);
    for c in ok {
        let inp = &c.inputs[0];
        let (at, n) = (word(inp, 0x10) as usize, usize::from(inp[0x8]));
        assert!(at + 8 * n + 4 <= inp.len(), "case {}: the row's reads fall outside the record", c.index);
        let points: Vec<(f32, f32)> = (0..n)
            .map(|i| (f32::from_bits(word(inp, at + 8 * i)), f32::from_bits(word(inp, at + 8 * i + 4))))
            .collect();
        let x = f32::from_bits(word(&c.inputs[1], 0));
        let snan = snan_row(&points.iter().flat_map(|&(a, b)| [a.to_bits(), b.to_bits()]).chain([x.to_bits()]).collect::<Vec<u32>>());
        match curve(&points, 0, x) {
            Ok(val) => {
                assert_eq!(quiet_if(snan, c.output_u32(0)), quiet_if(snan, val.to_bits()), "case {} x {x:?} points {points:?}", c.index);
                compared += 1;
            }
            Err(AutomationError::PastLastPoint { .. }) => {
                // The exe's own search: no segment has `x0 < x` (unordered counts as "below") and `x_i < x <= x_{i+1}`.
                let search = match points.first() {
                    None => true,
                    Some(&(x0, _)) => x0.partial_cmp(&x).is_none_or(|o| o.is_lt()),
                };
                let found = points.windows(2).any(|w| x > w[0].0 && w[1].0 >= x);
                assert!(search && !found, "case {} x {x:?}: the port reports past the end where the exe finds a segment", c.index);
                past_end += 1;
            }
            Err(e) => panic!("case {}: unexpected {e}", c.index),
        }
    }
    assert!(compared > 0 && past_end > 0, "both answers: {compared} values, {past_end} past the end");
}

// OPEN 0x83F7E0: a curve record with count 0 (`[edx+8] == 0`). The exe reads point 0 at `[edx+0x10]` whatever the count
// and returns its y when x0 >= x (`0x83F7E3..0x83F7F4`). Inputs: n 0, x0 1.0, y0 7.0, x 0.5. The exe returns 7.0
// (`0x40E00000`; scratch vectors run with `mercs2_probe fn-vectors`). The port's `automation::curve` gets an empty slice and
// returns `Err(PastLastPoint)` (`automation.rs`, `let Some(&(x0, y0)) = points.first() else`). The spec generates counts 1..16
// only, so `fn_0083f7e0_curve` above covers those and nothing for count 0.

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
        let car = CarEngine { speed, ..CarEngine::default() };
        let boat = BoatEngine { speed, ..BoatEngine::default() };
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

/// `0x82D920`, `Decks::current_cue` (`decks.rs`): the first deck in the order 0, 1, 2 whose state is playing, fading in or
/// held answers with its cue; no such deck answers 0. The rows' deck words are set into the port's decks through
/// `set_deck_for_test` (a cue word of -1 is the port's `None`) and `current_cue` is compared with the exe's `eax` on every
/// row. The branch counts come from the exe's own state words, so each branch is reached by some row.
///
/// Covers only deck state words 0 to 5, the ones the port's `DeckState` has; the spec generates no other word. The
/// function stays open for the state words 6 and up (see the handover).
#[test]
fn fn_0082d920_current_cue_state_words_0_to_5() {
    use mercs2_audio::decks::{DeckState, Decks};
    let v = load(include_str!("fn_vectors/0082d920.vec"), "0x0082d920");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (213, 0));
    let mut branch = [0u32; 4];
    for c in ok {
        let inp = &c.inputs[0];
        let mut decks = Decks::default();
        let mut live = None;
        for (i, (state_at, cue_at)) in [(0xC_usize, 0x4_usize), (0x34, 0x2C), (0x70, 0x68)].into_iter().enumerate() {
            let word_state = word(inp, state_at);
            let state = match word_state {
                0 => DeckState::Playing,
                1 => DeckState::Idle,
                2 => DeckState::FadingIn,
                3 => DeckState::FadingOut,
                4 => DeckState::Held,
                5 => DeckState::Leaving,
                s => panic!("case {}: deck {i} state {s} is outside the port's DeckState", c.index),
            };
            let cue = word(inp, cue_at);
            decks.set_deck_for_test(i, state, if cue == u32::MAX { None } else { Some(cue) });
            if live.is_none() && matches!(word_state, 0 | 2 | 4) {
                live = Some(i);
            }
        }
        assert_eq!(decks.current_cue(), c.output_u32(0), "case {}", c.index);
        branch[live.unwrap_or(3)] += 1;
    }
    assert!(
        branch.iter().all(|&n| n > 0),
        "every branch: deck 0 {}, deck 1 {}, deck 2 {}, none {}",
        branch[0],
        branch[1],
        branch[2],
        branch[3]
    );
}
