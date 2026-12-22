//! The reader the in-crate vector tests share (`drop_zone`, `planner`, `mind`): the exe functions they check work on
//! private state, so their tests sit inside the module that owns it. The tests of what the crate exports are in
//! `tests/fn_vectors.rs`, which has its own copy of these three functions (an integration test cannot see this module).
//! Vectors files: `tests/fn_vectors/<va>.vec`, made by `mercs2_probe fn-vectors` from the spec beside each.

use mercs2_core::glam::Vec3;
use mercs2_formats::fn_vectors::{Case, End, Vectors};

use crate::mind::{Along, Goal, PathEnd};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

/// Parse a vectors file and check it is for `function` and for the image above.
pub(crate) fn load(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    v
}

/// The cases that returned, and how many did not.
pub(crate) fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
    let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
    let other = v.cases.len() - ok.len();
    (ok, other)
}

/// The little-endian word at `off` of a captured buffer.
pub(crate) fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// Whether the exe's float output word `exe` and the port's `port` agree. Bit for bit, with one exception: the NaN an invalid
/// operation gives (`0·∞`, `∞−∞`, `0/0`, the root of a negative) is `0xFFC00000` on any x86 processor, which is what the exe
/// gives, and `0x7FC00000` on the arm64 machine the tests run on, for the same Rust. So the exe's `0xFFC00000` and the port's
/// `0x7FC00000` compare equal, and nothing else is loosened: any other NaN payload, or the pair the other way round, differs
/// (main, 2026-12-22).
pub(crate) fn same_f32(exe: u32, port: f32) -> bool {
    exe == port.to_bits() || (exe == 0xFFC0_0000 && port.to_bits() == 0x7FC0_0000)
}

/// The goal record of `0x38` bytes at `off`, as the port's [`Goal`] carries it: kind `+0x00`, target `+0x04`, weight
/// `+0x08`, keep `+0x0C`, the place `+0x10..+0x1C`, seats `+0x1C`, the path's start (low word of `+0x20`), haste `+0x24`,
/// timeout `+0x28`, running `+0x34`, marked `+0x35`. Not mapped: `+0x2C`, `+0x30` and the 12 bytes after an order's goal (their
/// meaning is not read), and bits 16 and up of `+0x20` (the end and the reverse of a path, whose codes are not read; a test
/// asserts they are 0 in every record it reads, so this function's `after` and `reverse` are not compared). The drop height
/// is not read from the record and is not compared.
pub(crate) fn goal_at(b: &[u8], off: usize) -> Goal {
    let f = |o: usize| f32::from_bits(word(b, off + o));
    Goal {
        kind: word(b, off),
        target: word(b, off + 0x04),
        weight: f(0x08),
        keep: f(0x0C),
        at: Some(Vec3::new(f(0x10), f(0x14), f(0x18))),
        seats: word(b, off + 0x1C) as i32,
        along: Some(Along {
            start: i32::from(word(b, off + 0x20) as u16 as i16),
            after: PathEnd::Stop,
            reverse: false,
            haste: f(0x24),
            timeout: f(0x28),
        }),
        running: b[off + 0x34] != 0,
        marked: b[off + 0x35] != 0,
        drop_height: 0.0,
    }
}

/// Whether two goals hold the same bits in every field they map (a `Goal` compares floats by value, and a NaN would differ).
pub(crate) fn same_goal(a: &Goal, b: &Goal) -> bool {
    let same_f = |x: f32, y: f32| x.to_bits() == y.to_bits();
    let same_v = |x: Vec3, y: Vec3| same_f(x.x, y.x) && same_f(x.y, y.y) && same_f(x.z, y.z);
    a.kind == b.kind
        && a.target == b.target
        && same_f(a.weight, b.weight)
        && same_f(a.keep, b.keep)
        && a.at.is_some_and(|x| b.at.is_some_and(|y| same_v(x, y)))
        && a.at.is_some() == b.at.is_some()
        && a.seats == b.seats
        && a.along.is_some_and(|x| b.along.is_some_and(|y| x.start == y.start && x.after == y.after && x.reverse == y.reverse && same_f(x.haste, y.haste) && same_f(x.timeout, y.timeout)))
        && a.along.is_some() == b.along.is_some()
        && a.running == b.running
}
