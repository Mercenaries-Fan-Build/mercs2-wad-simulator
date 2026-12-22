//! Gates of the camera shake block (`mercs2_engine::camera_shake`) against the executable (pc-v10). Tables in
//! `gate_data/camera_shake/`, written by the `gate_shake_*.py` generators of
//! [camera collision](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/camera_collision/gates/),
//! which execute the exe's own bytes (`__libm_sse2_exp` hooked):
//!
//! - `entry_table.tsv`: `FUN_0070B790`, one entry's per-frame update, on 3,000 rows.
//! - `list_table.tsv`: `0x70C220` (add) and `0x70BB60` (remove) on 260 lists, 150 of them full.
//! - `kick_table.tsv`: `0x70BD20` (kick) on 1,000 rows and `0x70C160` (recoil) on 200.
//! - `step_table.tsv`: `FUN_0070C250` up to its call of `0x824FF0` on 400 random blocks and the five captures'.
//! - `update_table.tsv` is retired: `FUN_0070C250` whole is gated by `tests/fn_vectors/0070c250.vec` (D3DX and the rest run from the
//!   library code in the memory dump), see `fn_0070c250_update_equals_the_exe_with_the_library`.
//!
//! A NaN result is compared as NaN of either sign. Every other value is compared bit for bit.

#[path = "n12_distance/mod.rs"]
mod tables;

use mercs2_core::random::Lcg;
use mercs2_engine::camera_shake::{Oscillator, Shake, ShakeEntry, ShakeRecord};

fn rows(name: &str) -> Vec<tables::Row> {
    tables::rows(&format!("../camera_shake/{name}"))
}

fn same(got: u32, want: u32) -> bool {
    let (g, w) = (f32::from_bits(got), f32::from_bits(want));
    got == want || (g.is_nan() && w.is_nan())
}

/// The entry of dwords `i0..i13` / `o0..o13` of a row.
fn entry(r: &tables::Row, prefix: &str) -> ShakeEntry {
    let w = |k: usize| r.bits(&format!("{prefix}{k}"));
    let f = |k: usize| f32::from_bits(w(k));
    ShakeEntry {
        pos: [f(0), f(1), f(2)],
        dur1: f(3),
        dur2: f(4),
        amp: f(5),
        key: w(6),
        flags: w(7),
        out: [f(8), f(9), f(10)],
        t: f(11),
        fade_in: f(12),
        age: f(13),
    }
}

fn words(e: &ShakeEntry) -> [u32; 14] {
    [
        e.pos[0].to_bits(),
        e.pos[1].to_bits(),
        e.pos[2].to_bits(),
        e.dur1.to_bits(),
        e.dur2.to_bits(),
        e.amp.to_bits(),
        e.key,
        e.flags,
        e.out[0].to_bits(),
        e.out[1].to_bits(),
        e.out[2].to_bits(),
        e.t.to_bits(),
        e.fade_in.to_bits(),
        e.age.to_bits(),
    ]
}

#[test]
fn an_entry_update_equals_the_executables_on_every_row() {
    let table = rows("entry_table.tsv");
    assert_eq!(table.len(), 3000);
    let mut kept = 0;
    let mut dropped = 0;
    for r in &table {
        let mut e = entry(r, "i");
        let mut rng = Lcg::new(r.bits("rng"));
        let eye = [r.f("ex"), r.f("ey"), r.f("ez")];
        let keep = e.update(r.f("dt"), eye, &mut rng);
        assert_eq!(keep as i64, r.i("keep"), "line {}: keep", r.line);
        assert_eq!(rng.state, r.bits("rng_out"), "line {}: random state", r.line);
        let want = entry(r, "o");
        for (k, (g, w)) in words(&e).iter().zip(words(&want)).enumerate() {
            assert!(same(*g, w), "line {}: dword {k}: got {g:08X} want {w:08X}", r.line);
        }
        if keep {
            kept += 1;
        } else {
            dropped += 1;
        }
    }
    assert!(kept > 300 && dropped > 300, "the table covers both outcomes: {kept} kept, {dropped} dropped");
}

/// The `i`-th 8-digit hex word of a row field.
fn word(field: &str, i: usize) -> u32 {
    u32::from_str_radix(&field[8 * i..8 * i + 8], 16).unwrap_or_else(|e| panic!("{field:?}: {e}"))
}

fn words_of(field: &str) -> Vec<u32> {
    assert_eq!(field.len() % 8, 0, "{field:?}");
    (0..field.len() / 8).map(|i| word(field, i)).collect()
}

fn entries_from(field: &str) -> Vec<ShakeEntry> {
    let w = words_of(field);
    assert_eq!(w.len() % 14, 0);
    w.chunks(14)
        .map(|c| {
            let f = |k: usize| f32::from_bits(c[k]);
            ShakeEntry { pos: [f(0), f(1), f(2)], dur1: f(3), dur2: f(4), amp: f(5), key: c[6], flags: c[7], out: [f(8), f(9), f(10)], t: f(11), fade_in: f(12), age: f(13) }
        })
        .collect()
}

/// A block from a row's count, entries and the 36 scalar / oscillator words (`S + 0x384`, `.388`, `.38C`, `.390`,
/// `.394`, `.398`, then the input and value of A0..4, B0..4, C0..4).
fn shake_from(n: i64, ents: &str, sv: &str) -> Shake {
    let mut s = Shake::default();
    let e = entries_from(ents);
    assert_eq!(e.len() as i64, n);
    for (i, x) in e.iter().enumerate() {
        s.entries[i] = *x;
    }
    s.count = n as i32;
    let w = words_of(sv);
    assert_eq!(w.len(), 36);
    let f = |k: usize| f32::from_bits(w[k]);
    s.max_out2 = f(0);
    s.max_out3 = f(1);
    s.aim_yaw = f(2);
    s.aim_pitch = f(3);
    s.scale = f(4);
    s.scale2 = f(5);
    for (g, group) in [&mut s.a, &mut s.b, &mut s.c].into_iter().enumerate() {
        for (i, o) in group.iter_mut().enumerate() {
            let k = 6 + 10 * g + 2 * i;
            *o = Oscillator { u: f(k), x: f(k + 1) };
        }
    }
    s
}

fn sv_of(s: &Shake) -> Vec<u32> {
    let mut v = vec![s.max_out2, s.max_out3, s.aim_yaw, s.aim_pitch, s.scale, s.scale2];
    for group in [&s.a, &s.b, &s.c] {
        for o in group.iter() {
            v.push(o.u);
            v.push(o.x);
        }
    }
    v.iter().map(|x| x.to_bits()).collect()
}

fn ent_words(s: &Shake) -> Vec<u32> {
    s.entries.iter().take(s.count.max(0) as usize).flat_map(words).collect()
}

fn check_words(line: usize, what: &str, got: &[u32], want: &[u32]) {
    assert_eq!(got.len(), want.len(), "line {line}: {what}: {} words, want {}", got.len(), want.len());
    for (k, (g, w)) in got.iter().zip(want).enumerate() {
        assert!(same(*g, *w), "line {line}: {what} word {k}: got {g:08X} want {w:08X}");
    }
}

fn check_state(r: &tables::Row, s: &Shake, prefix: &str) {
    assert_eq!(s.count as i64, r.i(&format!("{prefix}n")), "line {}: count", r.line);
    check_words(r.line, "entries", &ent_words(s), &words_of(r.s(&format!("{prefix}ent"))));
    check_words(r.line, "state", &sv_of(s), &words_of(r.s(&format!("{prefix}sv"))));
}

#[test]
fn the_list_operations_equal_the_executables_on_every_row() {
    let table = rows("list_table.tsv");
    assert_eq!(table.len(), 260);
    let (mut evicted, mut refused) = (0, 0);
    for r in &table {
        let mut s = shake_from(r.i("n"), r.s("ent"), &"00000000".repeat(36));
        let n_in = s.count;
        match r.s("op") {
            "add" => {
                let eye = [r.f("ex"), r.f("ey"), r.f("ez")];
                let pos = [r.f("px"), r.f("py"), r.f("pz")];
                s.add(r.bits("key"), eye, pos, r.f("dur"), r.f("amp"), r.i("type1") != 0, r.i("group") != 0);
                if n_in == 16 && s.count == 16 {
                    evicted += 1;
                }
                if s.count == n_in && n_in < 16 {
                    refused += 1;
                }
            }
            "remove" => s.remove(r.bits("key")),
            op => panic!("line {}: op {op}", r.line),
        }
        assert_eq!(s.count as i64, r.i("n_out"), "line {}: count", r.line);
        check_words(r.line, "entries", &ent_words(&s), &words_of(r.s("ent_out")));
    }
    assert!(evicted > 50 && refused > 5, "the table covers eviction and refusal: {evicted} evicted, {refused} refused");
}

#[test]
fn a_kick_and_a_recoil_equal_the_executables_on_every_row() {
    let table = rows("kick_table.tsv");
    assert_eq!(table.len(), 1200);
    for r in &table {
        let mut s = shake_from(0, "", r.s("sv"));
        let mut rng = Lcg::new(r.bits("rng"));
        match r.s("op") {
            "kick" => {
                let v3 = |a: &str, b: &str, c: &str| [r.f(a), r.f(b), r.f(c)];
                s.kick(v3("px", "py", "pz"), v3("ex", "ey", "ez"), [r.f("qx"), r.f("qy"), r.f("qz"), r.f("qw")], r.f("amp"), r.i("offsets") != 0, r.i("group") != 0);
            }
            "recoil" => s.recoil(r.f("amp"), &mut rng),
            op => panic!("line {}: op {op}", r.line),
        }
        assert_eq!(rng.state, r.bits("rng_out"), "line {}: random state", r.line);
        check_words(r.line, "state", &sv_of(&s), &words_of(r.s("sv_out")));
    }
}

fn record_from(field: &str) -> ShakeRecord {
    let w = words_of(field);
    assert_eq!(w.len(), 8);
    let f = |k: usize| f32::from_bits(w[k]);
    ShakeRecord { pos: [f(0), f(1), f(2)], counter: w[3], quat: [f(4), f(5), f(6), f(7)] }
}

fn record_words(r: &ShakeRecord) -> Vec<u32> {
    vec![r.pos[0].to_bits(), r.pos[1].to_bits(), r.pos[2].to_bits(), r.counter, r.quat[0].to_bits(), r.quat[1].to_bits(), r.quat[2].to_bits(), r.quat[3].to_bits()]
}

#[test]
fn the_step_equals_the_executables_on_every_row() {
    let table = rows("step_table.tsv");
    assert_eq!(table.len(), 405);
    let mut ended = 0;
    for r in &table {
        let mut s = shake_from(r.i("n"), r.s("ent"), r.s("sv"));
        let n_in = s.count;
        let mut rec = record_from(r.s("rec"));
        let mut rng = Lcg::new(r.bits("rng"));
        let pose = s.step(r.f("dt"), &mut rec, &mut rng);
        if s.count < n_in {
            ended += 1;
        }
        check_state(r, &s, "o_");
        check_words(r.line, "record", &record_words(&rec), &words_of(r.s("rec_out")));
        check_words(r.line, "offset", &pose.offset.map(f32::to_bits), &words_of(r.s("offset")));
        check_words(r.line, "local rotation", &pose.local.map(f32::to_bits), &words_of(r.s("local")));
        assert_eq!(rng.state, r.bits("rng_out"), "line {}: random state", r.line);
    }
    assert!(ended > 20, "the table covers entries ending: {ended}");
}

/// `0x70C250` whole against the exe's own bytes (`tests/fn_vectors/0070c250.{yaml,vec}`), with `0x824FF0`'s three D3DX calls
/// and the rest run from the library code the dump holds: the block `S` (count, up to three entries, the scalars and the
/// fifteen oscillators), the camera record, `dt` and the game's random state go in; the block, the record and the random state
/// come out. Rows the harness marks (`# nan:`) are skipped by `Vectors::is_evidence`; the one allowance is the exe's
/// invalid-operation NaN `0xFFC00000` equal to this host's `0x7FC00000`. This replaces `update_table.tsv`, whose D3DX calls
/// were transcriptions of the port's own `mercs2_core::d3dx` (its record column therefore held the port's old normalise).
#[test]
fn fn_0070c250_update_equals_the_exe_with_the_library() {
    use mercs2_formats::fn_vectors::{End, Vectors};
    let v = Vectors::parse(include_str!("fn_vectors/0070c250.vec")).expect("vectors parse");
    assert_eq!(v.header("function"), Some("0x0070c250"));
    assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
    let sv_offs: Vec<usize> = [0x384, 0x388, 0x38C, 0x390, 0x394, 0x398]
        .into_iter()
        .chain([0x39C, 0x3D8, 0x414].into_iter().flat_map(|base| (0..5).flat_map(move |i| [base + 12 * i + 4, base + 12 * i + 8])))
        .collect();
    let le = |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    let hex = |ws: Vec<u32>| ws.iter().map(|w| format!("{w:08X}")).collect::<String>();
    let host_nan = |got: u32, exe: u32| got == exe || (exe == 0xFFC0_0000 && got == 0x7FC0_0000);
    let (mut compared, mut ended, mut moved) = (0, 0, 0);
    for c in &v.cases {
        assert_eq!(c.end, End::Returned, "case {}", c.index);
        if !v.is_evidence(c.index) {
            continue;
        }
        let (dt, rec_in, s_in, rng_in) = (f32::from_bits(le(&c.inputs[0], 0)), &c.inputs[1], &c.inputs[2], le(&c.inputs[3], 0));
        let n = le(s_in, 0x380) as i32;
        let ents = hex((0..14 * n.max(0) as usize).map(|k| le(s_in, 4 * k)).collect());
        let sv = hex(sv_offs.iter().map(|&o| le(s_in, o)).collect());
        let mut s = shake_from(n as i64, &ents, &sv);
        let mut rec = record_from(&hex((0..8).map(|k| le(rec_in, 4 * k)).collect()));
        let mut rng = Lcg::new(rng_in);
        s.update(dt, &mut rec, &mut rng);
        let (s_out, rec_out) = (&c.outputs[0], &c.outputs[1]);
        let n_out = le(s_out, 0x380) as i32;
        assert_eq!(s.count, n_out, "case {}: count", c.index);
        let want_ents: Vec<u32> = (0..14 * n_out.max(0) as usize).map(|k| le(s_out, 4 * k)).collect();
        let want_sv: Vec<u32> = sv_offs.iter().map(|&o| le(s_out, o)).collect();
        let want_rec: Vec<u32> = (0..8).map(|k| le(rec_out, 4 * k)).collect();
        for (what, got, want) in [("entries", ent_words(&s), want_ents), ("state", sv_of(&s), want_sv), ("record", record_words(&rec), want_rec)] {
            assert_eq!(got.len(), want.len(), "case {}: {what}", c.index);
            for (k, (g, w)) in got.iter().zip(&want).enumerate() {
                assert!(host_nan(*g, *w), "case {} {what} word {k}: port {g:08X} exe {w:08X} (dt {dt}, n {n})", c.index);
            }
        }
        assert_eq!(rng.state, le(&c.outputs[2], 0), "case {}: random state", c.index);
        compared += 1;
        ended += usize::from(n_out < n);
        moved += usize::from(rec_in[..] != rec_out[..]);
    }
    assert!(compared > 500, "{compared} rows compared");
    assert!(ended > 10 && moved > 400, "the rows end entries ({ended}) and move the record ({moved})");
}

#[test]
fn the_handler_equals_the_executables_on_every_row() {
    use mercs2_engine::camera_shake::{CameraPost, HandlerCamera};
    use mercs2_engine::vehicle::controls::CameraRecord;
    let table = rows("handler_table.tsv");
    assert_eq!(table.len(), 450);
    let mut handled = std::collections::HashSet::new();
    for r in &table {
        let mut s = shake_from(r.i("n"), r.s("ent"), r.s("sv"));
        let mut rng = Lcg::new(r.bits("rng"));
        let post = CameraPost {
            record: CameraRecord { h0: r.bits("h0"), h1: r.bits("h1"), id: r.bits("id"), value: r.f("f1") },
            f2: r.f("f2"),
            pos: [r.f("px"), r.f("py"), r.f("pz")],
            key: r.bits("key"),
        };
        let cam = HandlerCamera { eye: [r.f("ex"), r.f("ey"), r.f("ez")], quat: [r.f("qx"), r.f("qy"), r.f("qz"), r.f("qw")], class_type: r.i("ctype") as u32 };
        let cp = if r.s("cp") == "-" { None } else { Some(r.f("cp")) };
        s.handle(&post, &cam, r.i("enabled") != 0, &|_| Ok(cp), &mut rng).unwrap();
        handled.insert(post.record.id);
        assert_eq!(rng.state, r.bits("rng_out"), "line {}: random state", r.line);
        check_state(r, &s, "o_");
    }
    assert_eq!(handled.len(), 11, "every id and an unknown one");
}
