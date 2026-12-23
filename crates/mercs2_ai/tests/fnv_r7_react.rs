//! What a soldier does about what he has noticed (`mind`): how he feels about an entry, against the exe's bytes. The specs
//! beside the vectors files say what stands in for the callees the port does not have.

use mercs2_ai::mind::{player_flag, tell_standing, Known, PlayerSlot};
use support::*;

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    pub fn load(name: &str, function: u32) -> Vectors {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fn_vectors").join(name);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let v = Vectors::parse(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(v.header("function"), Some(format!("0x{function:08x}").as_str()), "{name}: function");
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"), "{name}: image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "{name} case {}: {}", c.index, c.detail);
        }
        v
    }

    pub fn input<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        let line = v.header("args").expect("an args line");
        let at = line.split(',').position(|a| a.split(':').next() == Some(name)).unwrap_or_else(|| panic!("no argument {name}"));
        &c.inputs[at]
    }

    pub fn capture(v: &Vectors, name: &str) -> usize {
        let line = v.header("captures").expect("a captures line");
        line.split(',').position(|a| a == name).unwrap_or_else(|| panic!("no capture {name}"))
    }

    pub fn output<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        &c.outputs[capture(v, name)]
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    pub fn float(b: &[u8], at: usize) -> f32 {
        f32::from_bits(word(b, at))
    }

    pub fn put(b: &mut [u8], at: usize, w: u32) {
        b[at..at + 4].copy_from_slice(&w.to_le_bytes());
    }

    /// The NaN an invalid operation gives: `0xFFC00000` on x86, which is what the exe writes, and `0x7FC00000` on the arm64
    /// machine the tests run on, for the same Rust. Where the exe's buffer holds the first and the port's the second at the
    /// same word, the port's is taken as the first; nothing else is loosened.
    pub fn host_nan(exe: &[u8], port: &mut [u8]) {
        for at in (0..port.len() / 4 * 4).step_by(4) {
            if word(exe, at) == 0xFFC0_0000 && word(port, at) == 0x7FC0_0000 {
                put(port, at, 0xFFC0_0000);
            }
        }
    }
}

/// The words of a `Known` the feelings read and write, from its bytes (as far as `b` reaches).
fn entry_of(b: &[u8]) -> Known {
    let at = |o: usize| if o + 4 <= b.len() { word(b, o) } else { 0 };
    let real = |o: usize| f32::from_bits(at(o));
    Known {
        flags: at(0),
        flags2: at(4),
        guid: at(0x40),
        source: at(0x48),
        relation: real(0xA0),
        at_a4: real(0xA4),
        at_ac: real(0xAC),
        at_e4: real(0xE4),
        flags_e8: at(0xE8),
        ..Known::default()
    }
}

/// The player records of the manager in `b`.
fn players_of(b: &[u8], case: u32) -> Vec<PlayerSlot> {
    let count = word(b, 0x4BC) as i32;
    assert!(count <= 2, "case {case}: {count} player records");
    (0..count.max(0) as usize).map(|i| PlayerSlot { guid: word(b, 0x414 + 0x54 * i), second: word(b, 0x45C + 0x54 * i), flags: word(b, 0x464 + 0x54 * i) }).collect()
}

/// What `0x56DDF0` was given in each call of a case.
fn told(v: &mercs2_formats::fn_vectors::Vectors, index: u32) -> Vec<u32> {
    let calls = v.calls(index as usize, capture(v, "calls")).expect("calls decode");
    calls.into_iter().map(|c| word(&c.args[0].bytes, 0)).collect()
}

#[test]
fn fn_00591950_player_flag() {
    let v = load("00591950.vec", 0x0059_1950);
    for c in &v.cases {
        let got = player_flag(&players_of(input(&v, c, "mgr"), c.index), word(input(&v, c, "guid"), 0));
        assert_eq!(got, output(&v, c, "eax")[0] != 0, "case {}", c.index);
    }
}

#[test]
fn fn_0056e340_counts() {
    let v = load("0056e340.vec", 0x0056_E340);
    for c in &v.cases {
        let players = players_of(input(&v, c, "mgr"), c.index);
        let got = entry_of(input(&v, c, "k")).counts(|g| player_flag(&players, g));
        assert_eq!(got, output(&v, c, "eax")[0] != 0, "case {}", c.index);
    }
}

#[test]
fn fn_005679f0_felt() {
    let v = load("005679f0.vec", 0x0056_79F0);
    for c in &v.cases {
        let players = players_of(input(&v, c, "mgr"), c.index);
        let got = entry_of(input(&v, c, "k")).felt(|g| player_flag(&players, g));
        assert_eq!(got.to_bits(), word(output(&v, c, "xmm0_lo32"), 0), "case {}", c.index);
    }
}

#[test]
fn fn_00589430_is_flagged_player() {
    let v = load("00589430.vec", 0x0058_9430);
    for c in &v.cases {
        let players = players_of(input(&v, c, "mgr"), c.index);
        let got = entry_of(input(&v, c, "k")).is_flagged_player(|g| player_flag(&players, g));
        assert_eq!(got, output(&v, c, "eax")[0] != 0, "case {}", c.index);
    }
}

#[test]
fn fn_0056b1e0_tell_standing() {
    let v = load("0056b1e0.vec", 0x0056_B1E0);
    for c in &v.cases {
        let f = |name: &str| float(input(&v, c, name), 0);
        let mut got = Vec::new();
        tell_standing(word(input(&v, c, "who"), 0), f("old"), f("new"), input(&v, c, "quiet")[0] != 0, |w| got.push(w));
        assert_eq!(got, told(&v, c.index), "case {}", c.index);
    }
}

/// `0x56EBB0`, `0x56E7D0` and `0x56E260` alike: the entry after `run`, and who was told.
fn feeling_rows(name: &str, function: u32, run: impl Fn(&mut Known, &mercs2_formats::fn_vectors::Vectors, &mercs2_formats::fn_vectors::Case, &mut Vec<u32>)) {
    let v = load(name, function);
    for c in &v.cases {
        let b = input(&v, c, "k");
        let mut k = entry_of(b);
        let mut got = Vec::new();
        run(&mut k, &v, c, &mut got);
        assert_eq!(got, told(&v, c.index), "case {} told", c.index);
        let mut want = b.to_vec();
        put(&mut want, 0xA0, k.relation.to_bits());
        put(&mut want, 0xE4, k.at_e4.to_bits());
        host_nan(output(&v, c, "out:k"), &mut want);
        assert_eq!(output(&v, c, "out:k"), want, "case {} entry", c.index);
    }
}

#[test]
fn fn_0056ebb0_set_feeling() {
    feeling_rows("0056ebb0.vec", 0x0056_EBB0, |k, v, c, got| {
        let quiet = input(v, c, "quiet")[0] != 0;
        k.set_feeling(float(input(v, c, "value"), 0), word(input(v, c, "who"), 0), quiet, |w| got.push(w));
    });
}

#[test]
fn fn_0056e7d0_set_relation() {
    feeling_rows("0056e7d0.vec", 0x0056_E7D0, |k, v, c, got| {
        let quiet = input(v, c, "quiet")[0] != 0;
        k.set_relation(float(input(v, c, "value"), 0), word(input(v, c, "who"), 0), quiet, |w| got.push(w));
    });
}

#[test]
fn fn_0056e260_change_feeling() {
    feeling_rows("0056e260.vec", 0x0056_E260, |k, v, c, got| {
        let quiet = input(v, c, "quiet")[0] != 0;
        let players = players_of(input(v, c, "mgr"), c.index);
        let who = word(input(v, c, "who"), 0);
        k.change_feeling(float(input(v, c, "delta"), 0), who, |g| player_flag(&players, g), quiet, |w| got.push(w));
    });
}
