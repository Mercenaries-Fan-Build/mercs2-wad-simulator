//! The network manager's event-posting callbacks (`0x6CC140..0x6CC8F0`, slots of the vtable `0xBCFE84`) against the exe's own
//! bytes: each test reads the vectors files `mercs2_probe fn-vectors` wrote for the function's specs
//! (`tests/fn_vectors/<va>[_variant].yaml` -> `.vec`), feeds the same inputs to the port's own item and compares the event
//! buffer the exe handed to the queue post (`0x4BDDA0` / `0x4BDE40`, stubbed by a recording stub) byte for byte, the post
//! each event went through, and the order of the posts.
//!
//! The emulator's stack holds zeros where the exe writes nothing, so the whole buffer is compared: a word the port leaves
//! unwritten must be zero in the exe's buffer too.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_net::session_callbacks::{EventPost, NetEvent};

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

    /// The position of the argument `name` in the vectors file's `# args:` line.
    pub fn arg(v: &Vectors, name: &str) -> usize {
        let args = v.header("args").expect("args header");
        args.split(',').position(|a| a.split(':').next() == Some(name)).expect("argument is in the spec")
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The input word of argument `name` in case `c`.
    pub fn input(v: &Vectors, c: &Case, name: &str) -> u32 {
        word(&c.inputs[arg(v, name)], 0)
    }

    /// The bytes of the string buffer `name` in case `c`.
    pub fn buffer<'a>(v: &Vectors, c: &'a Case, name: &str) -> &'a [u8] {
        &c.inputs[arg(v, name)]
    }

    /// One call a recording stub saw: the stub's index, the event pointer's word and the event bytes behind it.
    pub struct Call {
        pub stub: u32,
        pub event: Vec<u8>,
    }

    /// Decode a `calls` output whose every call has one argument, the event pointer with the bytes behind it (`sizes[stub]`).
    pub fn calls(out: &[u8], sizes: &[usize]) -> Vec<Call> {
        let n = word(out, 0) as usize;
        let mut at = 4;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            let stub = word(out, at);
            at += 8;
            at += 4;
            let len = sizes[stub as usize];
            v.push(Call { stub, event: out[at..at + len].to_vec() });
            at += len;
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        v
    }

    /// The stub index each post is recorded under: `post_wide` is 0, `post_narrow` is 1.
    pub fn stub_of(post: EventPost) -> u32 {
        match post {
            EventPost::Wide => 0,
            EventPost::Narrow => 1,
        }
    }

    /// Compare the events the port returned with the calls the exe made: same count, same post, same bytes.
    pub fn same_events(case: u32, got: &[NetEvent], exe: &[Call]) {
        assert_eq!(got.len(), exe.len(), "case {case}: number of posts");
        for (g, e) in got.iter().zip(exe) {
            assert_eq!(stub_of(g.post()), e.stub, "case {case}: the post the event goes through");
            assert_eq!(g.bytes().len(), e.event.len(), "case {case}: the posted size");
            assert_eq!(g.bytes(), &e.event[..], "case {case}: the event buffer");
            assert_eq!(g.event_type(), word(&e.event, 0), "case {case}: the event type");
            for (i, b) in e.event.iter().enumerate() {
                assert!(*b == 0 || g.is_written(i), "case {case}: byte {i:#x} is nonzero in the exe's buffer but the port does not write it");
            }
        }
    }

    /// Run every returned case of every file through `run` (the port's item on the inputs) and compare its events with the
    /// calls the exe's stubs recorded. Returns the number of events compared.
    pub fn check(function: &str, files: &[(&str, usize)], run: impl Fn(&Vectors, &Case) -> Vec<NetEvent>) -> usize {
        let mut total = 0;
        for (text, rows) in files {
            let v = load(text, function);
            let (ok, other) = returned(&v);
            assert_eq!((ok.len(), other), (*rows, 0), "every row of {} returned", v.header("name").unwrap_or(""));
            for c in ok {
                let got = run(&v, c);
                let exe = calls(c.outputs.last().expect("calls output"), &[0x120, 0xD0]);
                same_events(c.index, &got, &exe);
                total += got.len();
            }
        }
        total
    }
}

use mercs2_net::session::Session;
use support::{buffer, check, input, load, returned, word};

/// `0x6CC140`: event `0x57`, no other word.
#[test]
fn fn_006cc140_post_event_57() {
    let n = check("0x006cc140", &[(include_str!("fn_vectors/006cc140.vec"), 8)], |_, _| vec![Session::post_event_57()]);
    assert_eq!(n, 8);
}

/// `0x6CC4A0`: event `0x55`, byte `+0x4B` cleared.
#[test]
fn fn_006cc4a0_post_event_55() {
    let n = check("0x006cc4a0", &[(include_str!("fn_vectors/006cc4a0.vec"), 7)], |_, _| vec![Session::post_event_55()]);
    assert_eq!(n, 7);
}

/// `0x6CC5A0`: event `0x59`, byte `+8` and dword `+0xC`.
#[test]
fn fn_006cc5a0_post_event_59() {
    let n = check("0x006cc5a0", &[(include_str!("fn_vectors/006cc5a0.vec"), 57)], |v, c| {
        vec![Session::post_event_59(input(v, c, "arg2"), input(v, c, "arg3"))]
    });
    assert_eq!(n, 57);
}

/// `0x6CC5E0`: event `0x5D`.
#[test]
fn fn_006cc5e0_post_event_5d() {
    let n = check("0x006cc5e0", &[(include_str!("fn_vectors/006cc5e0.vec"), 1)], |_, _| vec![Session::post_event_5d()]);
    assert_eq!(n, 1);
}

/// `0x6CC8F0`: event `0x61`.
#[test]
fn fn_006cc8f0_post_event_61() {
    let n = check("0x006cc8f0", &[(include_str!("fn_vectors/006cc8f0.vec"), 1)], |_, _| vec![Session::post_event_61()]);
    assert_eq!(n, 1);
}

/// `0x6CC800`: event `0x5E` (the sample's multiplayer session code), dword `+8`.
#[test]
fn fn_006cc800_post_event_5e() {
    let n = check("0x006cc800", &[(include_str!("fn_vectors/006cc800.vec"), 25)], |v, c| {
        vec![Session::post_event_5e(input(v, c, "arg0"))]
    });
    assert_eq!(n, 25);
}

/// `0x6CC650`: event `0x5B`, bytes `+8`, `+9` and dword `+0xC`.
#[test]
fn fn_006cc650_post_event_5b() {
    let n = check("0x006cc650", &[(include_str!("fn_vectors/006cc650.vec"), 58)], |v, c| {
        vec![Session::post_event_5b(input(v, c, "arg0"), input(v, c, "arg1"), input(v, c, "arg2"))]
    });
    assert_eq!(n, 58);
}

/// `0x6CC610`: event `0x15` when `arg1` equals the dword at `+0x28` of the object `arg0` points to; both sides.
#[test]
fn fn_006cc610_post_event_15() {
    let run = |v: &mercs2_formats::fn_vectors::Vectors, c: &mercs2_formats::fn_vectors::Case| {
        let object_28 = word(buffer(v, c, "obj"), 0x28);
        Session::post_event_15(object_28, input(v, c, "arg1"), input(v, c, "arg3")).into_iter().collect::<Vec<_>>()
    };
    let posted = check("0x006cc610", &[(include_str!("fn_vectors/006cc610_equal.vec"), 3)], run);
    assert_eq!(posted, 3, "the equal side posts once per row");
    let posted = check("0x006cc610", &[(include_str!("fn_vectors/006cc610_differ.vec"), 4)], run);
    assert_eq!(posted, 0, "the differing side posts nothing");
}

/// `0x6CC450`: the call into the event builder `0x6B37C0` (`eax` and nine stack words after the buffer pointer) and the post
/// of what the builder returned; the builder's result and the post are not ported, so the test compares the builder's
/// arguments and that the post got the builder's answer.
#[test]
fn fn_006cc450_post_built_event_call_part() {
    let v = load(include_str!("fn_vectors/006cc450.vec"), "0x006cc450");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (86, 0), "every row returned");
    for c in ok {
        let mut args = [0u32; 12];
        for (i, a) in args.iter_mut().enumerate() {
            *a = input(&v, c, &format!("arg{i}"));
        }
        let got = Session::post_built_event(&args);
        let out = c.outputs.last().expect("calls output");
        assert_eq!(word(out, 0), 2, "case {}: the builder, then the post", c.index);
        let mut at = 4;
        let mut calls: Vec<(u32, Vec<u32>)> = Vec::new();
        for _ in 0..2 {
            let stub = word(out, at);
            at += 8;
            let n = if stub == 0 { 11 } else { 1 };
            calls.push((stub, (0..n).map(|i| word(out, at + 4 * i)).collect()));
            at += 4 * n;
        }
        assert_eq!(at, out.len(), "case {}: the calls output is decoded to its end", c.index);
        assert_eq!(calls[0].0, 0, "case {}: the builder is called first", c.index);
        assert_eq!(calls[1].0, 1, "case {}: the post is called second", c.index);
        let b = &calls[0].1;
        assert_eq!(b[0], got.eax, "case {}: eax", c.index);
        assert_eq!(&b[2..], &got.stack[..], "case {}: the stack words after the buffer pointer", c.index);
        assert_eq!(calls[1].1[0], 0x1234_5678, "case {}: the post gets the builder's answer", c.index);
    }
}

/// `0x6CC830`: event `0x5F`, dwords `+8` and `+0xC` (a float's bits) and `strncpy(+0x10, name, 0x3F)`.
#[test]
fn fn_006cc830_post_event_5f() {
    let n = check(
        "0x006cc830",
        &[(include_str!("fn_vectors/006cc830_short.vec"), 35), (include_str!("fn_vectors/006cc830_long.vec"), 16)],
        |v, c| {
            let arg1 = f32::from_bits(input(v, c, "arg1"));
            vec![Session::post_event_5f(input(v, c, "arg0"), arg1, buffer(v, c, "name"))]
        },
    );
    assert_eq!(n, 51);
}

/// `0x6CC880`: event `0x60`, dwords `+8`, `+0xC`, a float at `+0x10` and two `strncpy` names at `+0x14` and `+0x50`.
#[test]
fn fn_006cc880_post_event_60() {
    let n = check(
        "0x006cc880",
        &[(include_str!("fn_vectors/006cc880_short.vec"), 35), (include_str!("fn_vectors/006cc880_long.vec"), 16)],
        |v, c| {
            let arg2 = f32::from_bits(input(v, c, "arg2"));
            vec![Session::post_event_60(input(v, c, "arg0"), input(v, c, "arg1"), arg2, buffer(v, c, "name_a"), buffer(v, c, "name_b"))]
        },
    );
    assert_eq!(n, 51);
}

/// `0x6CC520`: event `0x43` through the narrow post when the byte `arg9` is set, then event `0x5A` through the wide post
/// from the same buffer. The store of 1 at `this+0xF16E` is not part of the port (`Session` has no such field), so this test
/// covers the two posts of the function.
#[test]
fn fn_006cc520_post_events_43_5a_posts_only() {
    let files = [
        (include_str!("fn_vectors/006cc520_short.vec"), 5),
        (include_str!("fn_vectors/006cc520_long.vec"), 6),
        (include_str!("fn_vectors/006cc520_gen1.vec"), 7),
        (include_str!("fn_vectors/006cc520_gen2.vec"), 7),
    ];
    let n = check("0x006cc520", &files, |v, c| {
        Session::post_events_43_5a(
            input(v, c, "arg3"),
            input(v, c, "arg4"),
            buffer(v, c, "name"),
            input(v, c, "arg9"),
            input(v, c, "arg10"),
            input(v, c, "arg11"),
        )
    });
    assert!(n >= 25, "every row posts at least the wide event");
    let (skip, both) = files.iter().fold((0, 0), |(s, b), (text, _)| {
        let v = load(text, "0x006cc520");
        let (ok, _) = returned(&v);
        ok.iter().fold((s, b), |(s, b), c| if input(&v, c, "arg9") as u8 == 0 { (s + 1, b) } else { (s, b + 1) })
    });
    assert!(skip >= 2 && both >= 10, "both branches are reached: {skip} skip, {both} both");
}
