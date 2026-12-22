//! The lane w1_11_engine's exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own public item that
//! does the function's work, and compares every captured output bit for bit.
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

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// Whether a row is a signalling-NaN row: any of its float inputs (given as bits) is one. The harness's emulator keeps
    /// a signalling NaN's bits through `fld m32` / `fld m64`, where a real x87 quiets it at the load (with the invalid
    /// exception masked, as the game runs: Intel's manual, INFERRED here, nobody has run it on hardware). The port follows
    /// the processor, so on such a row both sides have their NaN outputs quieted before comparing; every other row compares
    /// bit for bit.
    pub fn snan_row(float_inputs: &[u32]) -> bool {
        float_inputs.iter().any(|&b| is_snan(b))
    }

    /// Bit equality of a float the port computed with the exe's captured word. The x86 indefinite NaN `0xFFC00000` (the
    /// exe's, for inf × 0 and inf − inf) is the arm64 default NaN `0x7FC00000` on this host, IEEE 754 leaves that sign to
    /// the host, so that pair may differ and nothing else. On a signalling-NaN row (see [`snan_row`]) both sides get the
    /// top mantissa bit set on every NaN before comparing.
    pub fn same_float(rust: f32, exe_bits: u32, snan: bool) -> bool {
        let (r, e) = if snan {
            let q = |b: u32| if b & 0x7F80_0000 == 0x7F80_0000 && b & 0x007F_FFFF != 0 { b | 0x0040_0000 } else { b };
            (q(rust.to_bits()), q(exe_bits))
        } else {
            (rust.to_bits(), exe_bits)
        };
        r == e || (e == 0xFFC0_0000 && r == 0x7FC0_0000)
    }
}

use support::{load, returned, same_float, snan_row, word};

/// `0x70B530`, oscillator A (`Oscillator::step_a`, `camera_shake.rs`): `u −= x·dt·300; u −= u·dt·7; x = u·dt + x`.
/// The exe reads the oscillator (`ecx`: u at +4, x at +8) and `dt` (the stack), writes `u` and `x` and nothing else.
/// The spec has no branch: every case returns, and the edge cases reach the NaN and infinity rows of the arithmetic.
#[test]
fn fn_0070b530_oscillator_a_step() {
    use mercs2_engine::camera_shake::Oscillator;
    let v = load(include_str!("fn_vectors/0070b530.vec"), "0x0070b530");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (357, 0));
    for c in ok {
        let inp = &c.inputs[0];
        let dt = c.input_f32(1);
        let (u, x) = (word(inp, 4), word(inp, 8));
        let snan = snan_row(&[u, x, dt.to_bits()]);
        let mut o = Oscillator { u: f32::from_bits(u), x: f32::from_bits(x) };
        o.step_a(dt);
        let out = &c.outputs[0];
        assert_eq!(word(out, 0), word(inp, 0), "case {} the vtable word is untouched", c.index);
        assert!(same_float(o.u, word(out, 4), snan), "case {} u: rust {:?} exe {:#010x}", c.index, o.u, word(out, 4));
        assert!(same_float(o.x, word(out, 8), snan), "case {} x: rust {:?} exe {:#010x}", c.index, o.x, word(out, 8));
    }
}

/// `0x70B580`, oscillator B (`Oscillator::step_b`): for `dt > 0`, `u −= u·dt·7`, then `x = (draw − 0.5)·u·0.2` with one
/// draw of the game's LCG (`[0xDFCBAC]`, two steps). For `dt <= 0` or NaN the object and the LCG state are left alone
/// (`comiss; jbe`). The vectors cover both: the edge `dt` values include 0, −0, negatives, NaN and infinities.
#[test]
fn fn_0070b580_oscillator_b_step() {
    use mercs2_core::random::Lcg;
    use mercs2_engine::camera_shake::Oscillator;
    let v = load(include_str!("fn_vectors/0070b580.vec"), "0x0070b580");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (358, 0));
    let (mut moved, mut idle) = (0, 0);
    for c in ok {
        let inp = &c.inputs[0];
        let dt = c.input_f32(1);
        let (u, x) = (word(inp, 4), word(inp, 8));
        let snan = snan_row(&[u, x, dt.to_bits()]);
        let mut o = Oscillator { u: f32::from_bits(u), x: f32::from_bits(x) };
        let mut rng = Lcg::new(word(&c.inputs[2], 0));
        o.step_b(dt, &mut rng);
        let out = &c.outputs[0];
        assert_eq!(word(out, 0), word(inp, 0), "case {} the vtable word is untouched", c.index);
        assert!(same_float(o.u, word(out, 4), snan), "case {} u: rust {:?} exe {:#010x}", c.index, o.u, word(out, 4));
        assert!(same_float(o.x, word(out, 8), snan), "case {} x: rust {:?} exe {:#010x}", c.index, o.x, word(out, 8));
        assert_eq!(rng.state, word(&c.outputs[1], 0), "case {} [0xDFCBAC]", c.index);
        if dt > 0.0 {
            moved += 1;
        } else {
            idle += 1;
        }
    }
    assert!(moved > 0 && idle > 0, "the cases reach both the dt > 0 path ({moved}) and the gate's skip ({idle})");
}

/// `0x70B610`, oscillator C (`Oscillator::step_c`): for `dt > 0`, k = dt·8, e = 1/(((k·0.235 + 0.48)·k + 1)·k + 1),
/// T = (x·8 + u)·dt, `u = (u − T·8)·e`, `x = (T + x)·e`. For `dt <= 0` or NaN nothing is written.
#[test]
fn fn_0070b610_oscillator_c_step() {
    use mercs2_engine::camera_shake::Oscillator;
    let v = load(include_str!("fn_vectors/0070b610.vec"), "0x0070b610");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (357, 0));
    let (total, mut idle) = (ok.len(), 0);
    for c in ok {
        let inp = &c.inputs[0];
        let dt = c.input_f32(1);
        let (u, x) = (word(inp, 4), word(inp, 8));
        let snan = snan_row(&[u, x, dt.to_bits()]);
        let mut o = Oscillator { u: f32::from_bits(u), x: f32::from_bits(x) };
        o.step_c(dt);
        let out = &c.outputs[0];
        assert_eq!(word(out, 0), word(inp, 0), "case {} the vtable word is untouched", c.index);
        assert!(same_float(o.u, word(out, 4), snan), "case {} u: rust {:?} exe {:#010x}", c.index, o.u, word(out, 4));
        assert!(same_float(o.x, word(out, 8), snan), "case {} x: rust {:?} exe {:#010x}", c.index, o.x, word(out, 8));
        if dt.is_nan() || dt <= 0.0 {
            idle += 1;
        }
    }
    assert!(idle > 0 && idle < total, "the cases reach both the dt > 0 path and the gate's skip ({idle} skips)");
}

/// `0x70A730`, the shake entry copy (`ShakeEntry::copy_from`): every field from the source, except the flags byte, of
/// which only bits 0 to 2 come from the source; the destination's other flag bits (and the three bytes above the byte)
/// stay. The entry is read from the 56-byte buffers field by field (`+0x00` pos, `+0x0C` dur1, `+0x10` dur2, `+0x14` amp,
/// `+0x18` key, `+0x1C` flags as the whole word, `+0x20` out, `+0x2C` t, `+0x30` fade_in, `+0x34` age).
#[test]
fn fn_0070a730_entry_copy() {
    use mercs2_engine::camera_shake::ShakeEntry;
    let v = load(include_str!("fn_vectors/0070a730.vec"), "0x0070a730");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (304, 0));
    // the float fields of the 56-byte entry (the key and flags words are integers)
    const FLOAT_OFFS: [usize; 12] = [0x0, 0x4, 0x8, 0xC, 0x10, 0x14, 0x20, 0x24, 0x28, 0x2C, 0x30, 0x34];
    for c in ok {
        let (dst, src) = (&c.inputs[0], &c.inputs[1]);
        let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
        let read = |b: &[u8]| ShakeEntry {
            pos: [f(b, 0), f(b, 4), f(b, 8)],
            dur1: f(b, 0xC),
            dur2: f(b, 0x10),
            amp: f(b, 0x14),
            key: word(b, 0x18),
            flags: word(b, 0x1C),
            out: [f(b, 0x20), f(b, 0x24), f(b, 0x28)],
            t: f(b, 0x2C),
            fade_in: f(b, 0x30),
            age: f(b, 0x34),
        };
        let float_bits: Vec<u32> = FLOAT_OFFS.iter().flat_map(|&o| [word(dst, o), word(src, o)]).collect();
        let snan = snan_row(&float_bits);
        let mut e = read(dst);
        e.copy_from(&read(src));
        let out = &c.outputs[0];
        let got = [
            (e.pos[0], 0x0),
            (e.pos[1], 0x4),
            (e.pos[2], 0x8),
            (e.dur1, 0xC),
            (e.dur2, 0x10),
            (e.amp, 0x14),
            (e.out[0], 0x20),
            (e.out[1], 0x24),
            (e.out[2], 0x28),
            (e.t, 0x2C),
            (e.fade_in, 0x30),
            (e.age, 0x34),
        ];
        for (val, o) in got {
            assert!(same_float(val, word(out, o), snan), "case {} float at +{o:#x}", c.index);
        }
        assert_eq!(e.key, word(out, 0x18), "case {} key at +0x18", c.index);
        assert_eq!(e.flags, word(out, 0x1C), "case {} flags word at +0x1C", c.index);
    }
}

/// `0x477860`, the SEGM row's record (`render_state.rs` `row_record`). PART ONLY, so the function is OPEN for the id value:
/// this checks the decision. The exe returns the id word the record holds for the row (at +0x5E when the masked view state
/// equals the coarser rung, +0x5C when it equals a nonzero finer rung, else +0x60); the port returns the record's kind
/// (`RECORD_COARSER`, `RECORD_FINER`, `RECORD_SHARED`) and keeps no id words. Per row, the kind must name the slot whose
/// word the exe returned. Every kind is reached by some row, and the record is read at 36·index as the exe reads it.
#[test]
fn fn_00477860_record_choice_part() {
    use mercs2_engine::render_state::{row_record, ViewLod, RECORD_COARSER, RECORD_FINER, RECORD_SHARED};
    let v = load(include_str!("fn_vectors/00477860.vec"), "0x00477860");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (309, 0));
    let mut kinds = [0usize; 3];
    for c in ok {
        let (view, recs, seg) = (&c.inputs[0], &c.inputs[2], &c.inputs[3]);
        let r = 36 * usize::from(u16::from_le_bytes([view[0x2B92], view[0x2B93]]));
        let rec = &recs[r..];
        let u16_at = |o: usize| u16::from_le_bytes([rec[o], rec[o + 1]]);
        let lod = ViewLod {
            this_rung: u16_at(0x4C),
            finer_rung: u16_at(0x4E),
            coarser_rung: u16_at(0x50),
            view_state: u16_at(0x52),
            rung: rec[0x54] as i8,
            frac: f32::from_bits(word(rec, 0x58)),
        };
        let kind = row_record(&lod, seg[3]);
        let slot = match kind {
            RECORD_COARSER => 0x5E,
            RECORD_FINER => 0x5C,
            RECORD_SHARED => 0x60,
            other => unreachable!("row_record returns one of three kinds, not {other}"),
        };
        kinds[kind as usize] += 1;
        let want = u32::from(u16::from_le_bytes([rec[slot], rec[slot + 1]]));
        assert_eq!(c.output_u32(0), want, "case {} kind {kind} names the slot +{slot:#x}", c.index);
    }
    assert!(kinds.iter().all(|&n| n > 0), "every kind is reached: {kinds:?}");
}

/// `0x70F9D0`, the shake block's constructor (`Shake::default`'s construction, `camera_shake.rs`): `0x401860` builds the 16
/// entries (`0x70FA30`) and the three groups of five oscillators (`0x70B510`, `0x70FA80`, `0x70FAA0`), then `0x70BAC0` runs
/// the reset. PART ONLY, so the function is OPEN: the port's `Shake::default` is compared on every word the exe writes except
/// two: the entries' flags words (`+0x1C`, which the exe leaves as the input had them: checked as an exe fact below; the
/// port's default writes 0, a value the port picked for a block whose initial flags the exe does not establish) and the
/// oscillators' vtable words (the port has no vtable word; the exe's three vtable constants are checked as an exe fact).
#[test]
fn fn_0070f9d0_shake_block_ctor_part() {
    use mercs2_engine::camera_shake::Shake;
    let v = load(include_str!("fn_vectors/0070f9d0.vec"), "0x0070f9d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (200, 0));
    const VTABLES: [u32; 3] = [0x00BC_E364, 0x00BD_204C, 0x00BD_2054];
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let s = Shake::default();
        for (i, e) in s.entries.iter().enumerate() {
            let o = 0x38 * i;
            let want = [
                (0x00, e.pos[0].to_bits()),
                (0x04, e.pos[1].to_bits()),
                (0x08, e.pos[2].to_bits()),
                (0x0C, e.dur1.to_bits()),
                (0x10, e.dur2.to_bits()),
                (0x14, e.amp.to_bits()),
                (0x18, e.key),
                (0x20, e.out[0].to_bits()),
                (0x24, e.out[1].to_bits()),
                (0x28, e.out[2].to_bits()),
                (0x2C, e.t.to_bits()),
                (0x30, e.fade_in.to_bits()),
                (0x34, e.age.to_bits()),
            ];
            for (off, bits) in want {
                assert_eq!(word(out, o + off), bits, "case {} entry {i} at +{off:#x}", c.index);
            }
            assert_eq!(word(out, o + 0x1C), word(inp, o + 0x1C), "case {} entry {i} flags: the exe leaves them", c.index);
        }
        let scalars = [
            (0x380, s.count as u32),
            (0x384, s.max_out2.to_bits()),
            (0x388, s.max_out3.to_bits()),
            (0x38C, s.aim_yaw.to_bits()),
            (0x390, s.aim_pitch.to_bits()),
            (0x394, s.scale.to_bits()),
            (0x398, s.scale2.to_bits()),
        ];
        for (off, bits) in scalars {
            assert_eq!(word(out, off), bits, "case {} scalar at +{off:#x}", c.index);
        }
        for (g, (group, base)) in [(&s.a, 0x39C), (&s.b, 0x3D8), (&s.c, 0x414)].into_iter().enumerate() {
            for (j, osc) in group.iter().enumerate() {
                let o = base + 12 * j;
                assert_eq!(word(out, o), VTABLES[g], "case {} group {g} oscillator {j}: the exe's vtable word", c.index);
                assert_eq!(word(out, o + 4), osc.u.to_bits(), "case {} group {g} oscillator {j} u", c.index);
                assert_eq!(word(out, o + 8), osc.x.to_bits(), "case {} group {g} oscillator {j} x", c.index);
            }
        }
    }
}

/// `0x50F6B0`, `TinyRecord::set_ruined` (`render_state.rs`): the slot's float at `[edx]`, the ruined flag in `ecx`. The
/// exe leaves a slot alone when its "ruined" state (1.0 or 2.0 is intact, anything else ruined) already equals the flag,
/// else writes the shown or hidden value of the flag. The flag is a bool in the port; the spec gives 0 and 1 only.
#[test]
fn fn_0050f6b0_set_ruined() {
    use mercs2_engine::render_state::TinyRecord;
    let v = load(include_str!("fn_vectors/0050f6b0.vec"), "0x0050f6b0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (220, 0));
    for c in ok {
        let (f_in, flag) =(word(&c.inputs[0], 0), word(&c.inputs[1], 0));
        assert!(flag <= 1, "case {} flag {flag} is a bool here", c.index);
        let mut rec = TinyRecord::new(1);
        rec.floats[0] = f32::from_bits(f_in);
        rec.set_ruined(0, flag == 1);
        let snan = snan_row(&[f_in]);
        assert!(same_float(rec.floats[0], word(&c.outputs[0], 0), snan), "case {} slot {f_in:#010x} flag {flag}: rust {:#010x} exe {:#010x}", c.index, rec.floats[0].to_bits(), word(&c.outputs[0], 0));
    }
}

/// `0x470740`, the LOD rung and its fraction (`rung`, `render_state.rs`): the metric in xmm0, `k` on the stack, the model
/// object in edx (rung count `+0x7C`, min LOD `+0x80`, unit `+0x84`); writes the rung byte and the fraction. Both paths of the
/// fraction are reached (the zero fraction at the minimum rung, and the general one), and the rung at the top of the range.
#[test]
fn fn_00470740_rung() {
    use mercs2_engine::render_state::rung;
    let v = load(include_str!("fn_vectors/00470740.vec"), "0x00470740");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (471, 0));
    let (mut zero_frac, mut general, mut top) = (0, 0, 0);
    for c in ok {
        let (metric, k) = (word(&c.inputs[0], 0), word(&c.inputs[1], 0));
        let model = &c.inputs[2];
        let rung_count = i32::from_le_bytes(model[0x7C..0x80].try_into().expect("4 bytes"));
        let min_lod = i32::from_le_bytes(model[0x80..0x84].try_into().expect("4 bytes"));
        let unit = f32::from_bits(word(model, 0x84));
        let (r, frac) = rung(f32::from_bits(metric), f32::from_bits(k), rung_count, min_lod, unit);
        let snan = snan_row(&[metric, k, word(model, 0x84)]);
        assert_eq!(i32::from(r as u8), i32::from(c.outputs[0][0]), "case {} rung byte", c.index);
        assert!(same_float(frac, word(&c.outputs[1], 0), snan), "case {} fraction: rust {:?} exe {:#010x}", c.index, frac, word(&c.outputs[1], 0));
        if i32::from(r) == min_lod {
            zero_frac += 1;
        } else {
            general += 1;
        }
        // `SUB ECX,0x1` at `0x47077F` wraps in 32 bits (i32::MIN becomes i32::MAX).
        if i32::from(r) == rung_count.wrapping_sub(1) {
            top += 1;
        }
    }
    assert!(zero_frac > 0 && general > 0 && top > 0, "every path is reached: zero {zero_frac}, general {general}, top {top}");
}

/// `0x70BAC0`, the shake block's reset (`Shake::default`'s reset, `camera_shake.rs`), PART ONLY so the function is OPEN: the
/// reset writes the scalars and the 16 entries except their flags words, and it does not touch the oscillator groups (the
/// constructor's). Compared: the port's `Shake::default` on those fields, bit for bit. The flags words are the exe's fact
/// (left as the input had them); the port's default writes 0 there (see the handover).
#[test]
fn fn_0070bac0_reset_part() {
    use mercs2_engine::camera_shake::Shake;
    let v = load(include_str!("fn_vectors/0070bac0.vec"), "0x0070bac0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (200, 0));
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let s = Shake::default();
        for (i, e) in s.entries.iter().enumerate() {
            let o = 0x38 * i;
            let want = [
                (0x00, e.pos[0].to_bits()),
                (0x04, e.pos[1].to_bits()),
                (0x08, e.pos[2].to_bits()),
                (0x0C, e.dur1.to_bits()),
                (0x10, e.dur2.to_bits()),
                (0x14, e.amp.to_bits()),
                (0x18, e.key),
                (0x20, e.out[0].to_bits()),
                (0x24, e.out[1].to_bits()),
                (0x28, e.out[2].to_bits()),
                (0x2C, e.t.to_bits()),
                (0x30, e.fade_in.to_bits()),
                (0x34, e.age.to_bits()),
            ];
            for (off, bits) in want {
                assert_eq!(word(out, o + off), bits, "case {} entry {i} at +{off:#x}", c.index);
            }
            assert_eq!(word(out, o + 0x1C), word(inp, o + 0x1C), "case {} entry {i} flags: the exe leaves them", c.index);
        }
        let scalars = [
            (0x380, s.count as u32),
            (0x384, s.max_out2.to_bits()),
            (0x388, s.max_out3.to_bits()),
            (0x38C, s.aim_yaw.to_bits()),
            (0x390, s.aim_pitch.to_bits()),
            (0x394, s.scale.to_bits()),
            (0x398, s.scale2.to_bits()),
        ];
        for (off, bits) in scalars {
            assert_eq!(word(out, off), bits, "case {} scalar at +{off:#x}", c.index);
        }
    }
}

/// `0x50F5E0`, `TinyRecord::set_drawn` (`render_state.rs`): the record in `ecx` (the key at +4, the drawn count a u8 at +9),
/// the drawn flag in `dl`, the slot's float at `[edi]`, and one stack argument that `push esi; mov esi,[esp+8]` loads into `esi`:
/// the world object the notify scans. The exe leaves the slot and the count alone when the slot's shown state (1.0 or 3.0)
/// already equals the flag; else it writes the new slot value and moves the count by one. A count that reaches 1 after a draw, or
/// 0 after an undraw, calls `0x50F9E0` with the record's key and the flag (1 after a draw, 0 after an undraw): the notify
/// (the native body `0x4E8E20`, run in the harness) finds the first world object whose node key equals the key and clears bit 0
/// of its flags word for flag 1, sets it for flag 0. The test compares that effect with the port's notify decision (`Some(flag)`
/// or `None`) and the record's key, and requires every other byte of both objects unchanged. The notify's own body is not a
/// port item (it is not compared as a function, and its counter decrement at `0x24F4BD4` and its return value are not read).
#[test]
fn fn_0050f5e0_set_drawn() {
    use mercs2_engine::render_state::TinyRecord;
    let v = load(include_str!("fn_vectors/0050f5e0.vec"), "0x0050f5e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (242, 0), "every row returns: the world object is the stack argument");
    let (mut draw_hit, mut undraw_hit, mut notified_no_match) = (0, 0, 0);
    for c in &v.cases {
        let rec_in = &c.inputs[0];
        let (key, count_in) = (word(rec_in, 4), rec_in[9]);
        let drawn = word(&c.inputs[1], 0) == 1;
        let slot_in = word(&c.inputs[2], 0);
        let mut rec = TinyRecord::new(1);
        rec.floats[0] = f32::from_bits(slot_in);
        rec.drawn = count_in;
        let notify = rec.set_drawn(0, drawn);
        let snan = snan_row(&[slot_in]);
        let rec_out = &c.outputs[0];
        let count_out = rec_out[9];
        assert_eq!(word(rec_out, 4), key, "case {} key", c.index);
        assert!(same_float(rec.floats[0], word(&c.outputs[1], 0), snan), "case {} slot {slot_in:#010x} drawn {drawn}: rust {:#010x} exe {:#010x}", c.index, rec.floats[0].to_bits(), word(&c.outputs[1], 0));
        assert_eq!(rec.drawn, count_out, "case {} count {count_in} drawn {drawn}", c.index);
        let expect = if count_out == count_in {
            None
        } else if drawn {
            (count_out == 1).then_some(true)
        } else {
            (count_out == 0).then_some(false)
        };
        assert_eq!(notify, expect, "case {} notify, count {count_in} -> {count_out} drawn {drawn}", c.index);
        // The notify's effect: inputs 3 = the world object (count at +0x2BF8), 4..=7 = obj0, node0, obj1, node1.
        let world_count = word(&c.inputs[3], 0x2BF8) as usize;
        let objects = [(&c.inputs[4], &c.inputs[5], &c.outputs[2]), (&c.inputs[6], &c.inputs[7], &c.outputs[3])];
        let hit = objects.iter().take(world_count).position(|(_, node, _)| word(node, 4) == key);
        for (j, (obj_in, _, obj_out)) in objects.iter().enumerate() {
            let flags_in = u16::from_le_bytes([obj_in[0x10], obj_in[0x11]]);
            let want = match (notify, hit) {
                (Some(flag), Some(h)) if h == j => if flag { flags_in & 0xFFFE } else { flags_in | 1 },
                _ => flags_in,
            };
            let got = u16::from_le_bytes([obj_out[0x10], obj_out[0x11]]);
            assert_eq!(got, want, "case {} object {j} flags: notify {notify:?} key {key:#x} hit {hit:?}", c.index);
            let rest = |b: &[u8]| [&b[..0x10], &b[0x12..]].concat();
            assert_eq!(rest(obj_out), rest(obj_in), "case {} object {j}: no other byte changes", c.index);
        }
        match (notify, hit) {
            (Some(true), Some(_)) => draw_hit += 1,
            (Some(false), Some(_)) => undraw_hit += 1,
            (Some(_), None) => notified_no_match += 1,
            _ => {}
        }
    }
    assert!(draw_hit > 0 && undraw_hit > 0 && notified_no_match > 0, "the rows reach a draw hit ({draw_hit}), an undraw hit ({undraw_hit}) and a notify with no matching object ({notified_no_match})");
}

/// `0x70A530`, `Shake::inherit` (`camera_shake.rs`): the new block takes the old one's 16 entries (each by `0x70A730`), the
/// count, the six scalars and the 15 oscillators' `u` and `x`. Both blocks are decoded from the 1104-byte layout the exe copies
/// (the spec's comment), the port's `inherit` runs on the decoded destination, and every field the exe writes is compared bit
/// for bit with the captured block. The oscillators sit in the groups a, b, c in address order (5 each); the first word of each
/// oscillator is not copied and not compared.
#[test]
fn fn_0070a530_shake_inherit() {
    use mercs2_engine::camera_shake::{Oscillator, Shake, ShakeEntry};
    let v = load(include_str!("fn_vectors/0070a530.vec"), "0x0070a530");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (200, 0));
    let f = |b: &[u8], o: usize| f32::from_bits(word(b, o));
    let entry = |b: &[u8], at: usize| ShakeEntry {
        pos: [f(b, at), f(b, at + 4), f(b, at + 8)],
        dur1: f(b, at + 0xC),
        dur2: f(b, at + 0x10),
        amp: f(b, at + 0x14),
        key: word(b, at + 0x18),
        flags: word(b, at + 0x1C),
        out: [f(b, at + 0x20), f(b, at + 0x24), f(b, at + 0x28)],
        t: f(b, at + 0x2C),
        fade_in: f(b, at + 0x30),
        age: f(b, at + 0x34),
    };
    let osc = |b: &[u8], i: usize| Oscillator { u: f(b, 0x39C + 12 * i + 4), x: f(b, 0x39C + 12 * i + 8) };
    let decode = |b: &[u8]| {
        let mut s = Shake::default();
        for (i, e) in s.entries.iter_mut().enumerate() {
            *e = entry(b, 0x38 * i);
        }
        s.count = word(b, 0x380) as i32;
        s.max_out2 = f(b, 0x384);
        s.max_out3 = f(b, 0x388);
        s.aim_yaw = f(b, 0x38C);
        s.aim_pitch = f(b, 0x390);
        s.scale = f(b, 0x394);
        s.scale2 = f(b, 0x398);
        for i in 0..5 {
            s.a[i] = osc(b, i);
            s.b[i] = osc(b, 5 + i);
            s.c[i] = osc(b, 10 + i);
        }
        s
    };
    const ENTRY_FLOATS: [usize; 12] = [0x0, 0x4, 0x8, 0xC, 0x10, 0x14, 0x20, 0x24, 0x28, 0x2C, 0x30, 0x34];
    for c in ok {
        let (dst_in, old_in) = (&c.inputs[0], &c.inputs[1]);
        let mut dst = decode(dst_in);
        dst.inherit(&decode(old_in));
        let out = &c.outputs[0];
        let mut floats = Vec::new();
        for src in [dst_in, old_in] {
            for i in 0..16 {
                floats.extend(ENTRY_FLOATS.iter().map(|&o| word(src, 0x38 * i + o)));
            }
            floats.extend([0x384, 0x388, 0x38C, 0x390, 0x394, 0x398].iter().map(|&o| word(src, o)));
            for i in 0..15 {
                floats.push(word(src, 0x39C + 12 * i + 4));
                floats.push(word(src, 0x39C + 12 * i + 8));
            }
        }
        let snan = snan_row(&floats);
        for (i, e) in dst.entries.iter().enumerate() {
            let at = 0x38 * i;
            let got = [(e.pos[0], 0x0), (e.pos[1], 0x4), (e.pos[2], 0x8), (e.dur1, 0xC), (e.dur2, 0x10), (e.amp, 0x14), (e.out[0], 0x20), (e.out[1], 0x24), (e.out[2], 0x28), (e.t, 0x2C), (e.fade_in, 0x30), (e.age, 0x34)];
            for (val, o) in got {
                assert!(same_float(val, word(out, at + o), snan), "case {} entry {i} float at +{o:#x}: rust {:#010x} exe {:#010x}", c.index, val.to_bits(), word(out, at + o));
            }
            assert_eq!(e.key, word(out, at + 0x18), "case {} entry {i} key", c.index);
            assert_eq!(e.flags, word(out, at + 0x1C), "case {} entry {i} flags", c.index);
        }
        assert_eq!(dst.count as u32, word(out, 0x380), "case {} count", c.index);
        for (val, o) in [(dst.max_out2, 0x384), (dst.max_out3, 0x388), (dst.aim_yaw, 0x38C), (dst.aim_pitch, 0x390), (dst.scale, 0x394), (dst.scale2, 0x398)] {
            assert!(same_float(val, word(out, o), snan), "case {} scalar at +{o:#x}: rust {:#010x} exe {:#010x}", c.index, val.to_bits(), word(out, o));
        }
        for i in 0..5 {
            for (o, k) in [(dst.a[i], i), (dst.b[i], 5 + i), (dst.c[i], 10 + i)] {
                assert!(same_float(o.u, word(out, 0x39C + 12 * k + 4), snan), "case {} oscillator {k} u", c.index);
                assert!(same_float(o.x, word(out, 0x39C + 12 * k + 8), snan), "case {} oscillator {k} x", c.index);
            }
        }
    }
}
