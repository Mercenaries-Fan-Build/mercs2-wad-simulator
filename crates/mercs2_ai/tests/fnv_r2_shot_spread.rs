//! The job r2_shot_spread's items of `fight.rs` against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same
//! inputs to the port's item, and compares what the exe captured bit for bit.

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

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The float at `off` of a captured buffer.
    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// An invalid operation (infinity minus infinity, zero times infinity, 0 / 0) gives `0xFFC00000` on any x86 processor, x87
    /// and SSE alike; the machine the tests run on may be an arm64 one, which gives `0x7FC00000` for the same Rust. The two
    /// words compare equal here, and nothing else is loosened: a NaN with any other payload, or the pair the other way round,
    /// is a difference.
    pub fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_ai::fight::{draw_place, error_and_spread, look_away, look_rows, skill_word, WeaponHint};
use mercs2_core::glam::Vec3;
use support::{float, load, returned, same_bits, word};

/// `0x587BC0`: the burst and the pause at a distance, given a hint record. Inputs 0 the record (52 bytes), 2 the distance, 7 the
/// AI manager (`+0x4BC` the viewer count); outputs 0 and 1 the two results. With no viewer (count 0) the answer of `0x591A60` is
/// 0 and the pause doubles: `seen` is false. With one viewer the exe's own answer is read off the row: the pause is either the
/// record's (`seen`) or twice it, and no row may be neither.
#[test]
fn fn_00587bc0_burst_and_pause_by_distance() {
    let v = load(include_str!("fn_vectors/00587bc0.vec"), "0x00587bc0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (135, 0));
    let (mut unseen_rows, mut seen_rows, mut single_rows, mut close_rows) = (0, 0, 0, 0);
    for c in ok {
        let mut b = [0u8; 52];
        b.copy_from_slice(&c.inputs[0]);
        let hint = WeaponHint::from_le(&b);
        let dist = float(&c.inputs[2], 0);
        let (exe_on, exe_off) = (word(&c.outputs[0], 0), word(&c.outputs[1], 0));
        let count = word(&c.inputs[7], 0x4BC);
        let mut matched = false;
        for seen in [false, true] {
            if count == 0 && seen {
                continue;
            }
            let (on, off) = hint.burst(dist, seen);
            if same_bits(exe_on, on.to_bits()) && same_bits(exe_off, off.to_bits()) {
                matched = true;
                if seen {
                    seen_rows += 1;
                } else {
                    unseen_rows += 1;
                }
                break;
            }
        }
        assert!(matched, "case {}: dist {dist} count {count} exe ({exe_on:#x}, {exe_off:#x}) hint {hint:?}", c.index);
        single_rows += usize::from(hint.single_shot);
        close_rows += usize::from(hint.burst_on_close != -1.0 || hint.burst_off_close != -1.0);
    }
    assert!(unseen_rows > 100 && single_rows > 3 && close_rows > 10, "unseen {unseen_rows} seen {seen_rows} single {single_rows} close {close_rows}");
}

/// `0x587BC0` for a shooter a viewer sees (`0x591A60` stubbed to answer 1): the pause as the record says, the answer the game
/// asks for (`seen = true`). No row of `00587bc0.vec` reaches it. Inputs as there.
#[test]
fn fn_00587bc0_seen_shooter_pauses_as_the_record_says() {
    let v = load(include_str!("fn_vectors/00587bc0_seen.vec"), "0x00587bc0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (135, 0));
    let mut paused = 0;
    for c in ok {
        let mut b = [0u8; 52];
        b.copy_from_slice(&c.inputs[0]);
        let (on, off) = WeaponHint::from_le(&b).burst(float(&c.inputs[2], 0), true);
        let (exe_on, exe_off) = (word(&c.outputs[0], 0), word(&c.outputs[1], 0));
        assert!(same_bits(exe_on, on.to_bits()) && same_bits(exe_off, off.to_bits()), "case {}: ({on}, {off}) against ({exe_on:#x}, {exe_off:#x})", c.index);
        paused += usize::from(off > 0.0);
    }
    assert!(paused > 100, "paused {paused}");
}

/// What [`look_away`] is given on a row: the enemy's forward (`+0x30` of the bone block the stubbed `0x6A38C0` answers), the
/// record's `+0x50` vector and `+0x5C` length, and the unfair word (`+0x1728`, `+0x172C`).
fn away_of(look: &[u8], skill: &[u8], bone: &[u8], more_than_one: bool) -> f32 {
    let v3 = |b: &[u8], o: usize| Vec3::new(float(b, o), float(b, o + 4), float(b, o + 8));
    let unfair = skill_word(float(skill, 0x1728), float(skill, 0x172C), more_than_one);
    look_away(v3(bone, 0x30), v3(look, 0x50), float(look, 0x5C), unfair)
}

/// `0x5591A0`: how far the enemy looks away, times the unfair word. Inputs 0 the agent (`+0x7F4` the enemy's record), 1 that
/// record, 2 the `Ai` record, 3 the bone block, 4 the byte `[0x1175E51]`; output 0 xmm0. The exe leaves with 0 for a null
/// record, a record whose `+0x04` lacks bit `0x40`, or one of kind 4 without bit 0 of `+0x00`; the port's item does not hold
/// those tests (its callers have no such words), so those rows only check the exe's 0.
#[test]
fn fn_005591a0_how_far_the_enemy_looks_away() {
    let v = load(include_str!("fn_vectors/005591a0.vec"), "0x005591a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (72, 0));
    let (mut computed, mut gated, mut behind, mut facing, mut joined_used) = (0, 0, 0, 0, 0);
    for c in ok {
        let (outer, look, skill, bone) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let exe = word(&c.outputs[0], 0);
        let (w0, w1) = (word(look, 0), word(look, 4));
        if word(outer, 0x7F4) == 0 || w1 & 0x40 == 0 || (w0 & 1 == 0 && w0 & 0x1E == 4) {
            assert_eq!(exe, 0, "case {}: the exe leaves with 0", c.index);
            gated += 1;
            continue;
        }
        let more_than_one = c.inputs[4][0] != 0;
        let away = away_of(look, skill, bone, more_than_one);
        assert!(same_bits(exe, away.to_bits()), "case {}: {away} against {exe:#x}", c.index);
        computed += 1;
        behind += usize::from(away > 0.0);
        facing += usize::from(away == 0.0);
        joined_used += usize::from(more_than_one && float(skill, 0x172C) != -1.0);
    }
    assert!(computed > 55 && gated >= 3 && behind > 20 && facing > 0 && joined_used > 0, "{computed} {gated} {behind} {facing} {joined_used}");
}

/// `0x559320`: the error and the width of the wandering point. Inputs 1 the enemy's record at `[outer + 0x7F4]`, 2 the
/// template's `Ai` record (`+0x1720` the lone player's word, `+0x1724` the joined game's), 4 the byte `[0x1175E51]`, 5 the
/// bone block with the enemy's forward; output 0 the two floats. `away` is [`look_away`]'s; only the row with no record has 0
/// by the exe's early way out.
#[test]
fn fn_00559320_error_and_spread_of_the_wandering_point() {
    let v = load(include_str!("fn_vectors/00559320.vec"), "0x00559320");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (40, 0));
    let (mut joined_used, mut solo_used, mut looked_away) = (0, 0, 0);
    for c in ok {
        let (solo, joined) = (float(&c.inputs[2], 0x1720), float(&c.inputs[2], 0x1724));
        let more_than_one = c.inputs[4][0] != 0;
        let steady = skill_word(solo, joined, more_than_one);
        if steady.to_bits() == joined.to_bits() && steady.to_bits() != solo.to_bits() {
            joined_used += 1;
        } else {
            solo_used += 1;
        }
        let away = if word(&c.inputs[0], 0x7F4) == 0 { 0.0 } else { away_of(&c.inputs[1], &c.inputs[2], &c.inputs[5], more_than_one) };
        looked_away += usize::from(away != 0.0);
        let (error, spread) = error_and_spread(away, steady);
        assert!(same_bits(word(&c.outputs[0], 0), error.to_bits()), "case {}: error {error} against {:#x}", c.index, word(&c.outputs[0], 0));
        assert!(same_bits(word(&c.outputs[0], 4), spread.to_bits()), "case {}: spread {spread} against {:#x}", c.index, word(&c.outputs[0], 4));
    }
    assert!(joined_used >= 2 && solo_used > 10 && looked_away > 15, "joined {joined_used} solo {solo_used} away {looked_away}");
}

/// `0x825540`: the matrix of someone looking at a point. Input 0 the eye, 2 the position; output 0 the 64 bytes: right, up and
/// forward rows and the position with 1.0 after it. The rows' fourth words are 0.
#[test]
fn fn_00825540_look_matrix_rows() {
    let v = load(include_str!("fn_vectors/00825540.vec"), "0x00825540");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (71, 0));
    let (mut identity, mut ordinary) = (0, 0);
    for c in ok {
        let v3 = |b: &[u8]| Vec3::new(float(b, 0), float(b, 4), float(b, 8));
        let (eye, at) = (v3(&c.inputs[0]), v3(&c.inputs[2]));
        let rows = look_rows(eye, at);
        let mut want = [0u32; 16];
        for (r, row) in rows.iter().enumerate() {
            want[r * 4..r * 4 + 3].copy_from_slice(&[row.x.to_bits(), row.y.to_bits(), row.z.to_bits()]);
        }
        want[12..15].copy_from_slice(&[at.x.to_bits(), at.y.to_bits(), at.z.to_bits()]);
        want[15] = 1.0f32.to_bits();
        for (i, w) in want.iter().enumerate() {
            assert!(same_bits(word(&c.outputs[0], i * 4), *w), "case {}: word {i}: {:#x} against {w:#x}", c.index, word(&c.outputs[0], i * 4));
        }
        if rows == [Vec3::X, Vec3::Y, Vec3::Z] {
            identity += 1;
        } else {
            ordinary += 1;
        }
    }
    assert!(identity >= 2 && ordinary > 50, "identity {identity} ordinary {ordinary}");
}

/// `0x5593B0`: the place a wandering point is drawn to, from far, spread and two normal draws. The draws are what `0x825190` gives
/// for the same seed in `00825190.vec` (its answer, then the number it keeps at `+8`). Inputs 0 far, 1 spread, 3 the draw state.
#[test]
fn fn_005593b0_drawn_place_of_the_wandering_point() {
    let v = load(include_str!("fn_vectors/005593b0.vec"), "0x005593b0");
    let draws = load(include_str!("fn_vectors/00825190.vec"), "0x00825190");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (48, 0));
    for c in ok {
        let seed = word(&c.inputs[3], 0);
        let d = draws.cases.iter().find(|d| word(&d.inputs[0], 0) == seed).expect("a draw row for the seed");
        assert_eq!(d.end, mercs2_formats::fn_vectors::End::Returned);
        let (a, b) = (float(&d.outputs[0], 0), float(&d.outputs[1], 8));
        let p = draw_place(float(&c.inputs[0], 0), float(&c.inputs[1], 0), a, b);
        assert!(
            same_bits(word(&c.outputs[0], 0), p.x.to_bits()) && same_bits(word(&c.outputs[0], 4), p.y.to_bits()),
            "case {} seed {seed}: {p:?} against {:#x} {:#x}",
            c.index,
            word(&c.outputs[0], 0),
            word(&c.outputs[0], 4)
        );
    }
}
