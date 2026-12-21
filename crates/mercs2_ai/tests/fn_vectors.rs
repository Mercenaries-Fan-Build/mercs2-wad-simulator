//! The AI crate's small exe functions against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the
//! exe's machine code run in the emulator on the spec's cases) and feeds the same inputs to the Rust that
//! does the function's work, comparing every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.
//! Every file's header holds the image's sha256 and the function; [`load`] checks both.

use mercs2_formats::fn_vectors::{Case, End, Vectors};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

/// Parse a vectors file and check it is for `function` and for the image above.
fn load(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    v
}

/// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
    let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
    let other = v.cases.len() - ok.len();
    (ok, other)
}

/// `0x584F70`: the stance is one of the three cover stances.
#[test]
fn fn_00584f70_in_cover() {
    let v = load(include_str!("fn_vectors/00584f70.vec"), "0x00584f70");
    let (ok, other) = returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 29);
    for c in ok {
        // the exe answers in `al`; `eax` is exactly 0 or 1, and the port's bool is that bit
        let exe = c.output_u32(0) as u8 != 0;
        assert_eq!(mercs2_ai::place::in_cover(c.input_u32(0)), exe, "case {} stance {:#x}", c.index, c.input_u32(0));
    }
}

/// `0x40DF10`: one draw of the game's random float, from `[0xDFCBAC]` (argument non-zero in its low byte) or from
/// `[0xDFCBB8]`; the port's [`mercs2_core::random::Lcg::next_unit`] is the generator both run.
#[test]
fn fn_0040df10_random_unit() {
    let v = load(include_str!("fn_vectors/0040df10.vec"), "0x0040df10");
    let (ok, other) = returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 163);
    for c in ok {
        let (state_b, state_a) = (c.input_u32(1), c.input_u32(2));
        let which_a = c.input_u32(0) as u8 != 0;
        let mut rng = mercs2_core::random::Lcg::new(if which_a { state_a } else { state_b });
        let drawn = rng.next_unit();
        assert_eq!(c.output_u32(0), drawn.to_bits(), "case {} draw", c.index);
        let (want_b, want_a) = if which_a { (state_b, rng.state) } else { (rng.state, state_a) };
        assert_eq!(c.output_u32(1), want_b, "case {} [0xDFCBB8]", c.index);
        assert_eq!(c.output_u32(2), want_a, "case {} [0xDFCBAC]", c.index);
    }
}

/// Whether the port's float bits are the exe's. The one allowance is the host's default NaN: an invalid operation (inf - inf,
/// 0 * inf) makes the x86 SSE unit write `0xFFC00000`, the arm64 unit `0x7FC00000`; the port compiled for x86_64 makes the
/// exe's. Every other NaN (payload, sign) and every number is compared bit for bit.
fn same_bits(port: u32, exe: u32) -> bool {
    port == exe || (cfg!(not(target_arch = "x86_64")) && port == 0x7FC0_0000 && exe == 0xFFC0_0000)
}

/// The little-endian word at `off` of a captured buffer.
fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// `0x412850`: the flags of the band a relation is in, on the object whose limits are the port's bands. The exe
/// reads the flag of band `k` at `+0x360 + 4k` (its walk's index starts at 1).
#[test]
fn fn_00412850_relation_flags() {
    let v = load(include_str!("fn_vectors/00412850.vec"), "0x00412850");
    let (ok, other) = returned(&v);
    // the one fault is the relation 100.1 itself, the last limit: the walk goes on past the limits into the object's other
    // fields (the port answers 0 there; the object's bytes are not known)
    assert_eq!(other, 1);
    let faulted: Vec<f32> = v.cases.iter().filter(|c| c.end == End::Fault).map(|c| c.input_f32(0)).collect();
    assert_eq!(faulted, [100.1f32]);
    assert_eq!(ok.len(), 133);
    for c in ok {
        let x = c.input_f32(0);
        assert_eq!(mercs2_ai::mind::relation_flags(x), c.output_u32(0), "case {} relation {x}", c.index);
    }
}

/// `0x4FF620`: the path object made ready: no nodes, no edges, both ends at the origin `[0x11766F0]`.
#[test]
fn fn_004ff620_road_path_default() {
    let v = load(include_str!("fn_vectors/004ff620.vec"), "0x004ff620");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (7, 0));
    let p = mercs2_ai::road_graph::RoadPath::default();
    for c in ok {
        let o = &c.outputs[1];
        assert_eq!(word(o, 0), 0xBB3350, "the vtable the port does not model");
        assert_eq!(o[4] != 0, p.ready);
        let half = |off: usize| u16::from_le_bytes([o[off], o[off + 1]]);
        assert_eq!((half(6), half(8), half(0xA)), (p.start, p.goal, p.reached));
        assert_eq!(word(o, 0xC), p.edge_count);
        for i in 0..3 {
            assert_eq!(word(o, 0x10 + 4 * i), p.from[i].to_bits(), "case {} from[{i}]", c.index);
            assert_eq!(word(o, 0x1C + 4 * i), p.to[i].to_bits(), "case {} to[{i}]", c.index);
        }
        assert_eq!(word(o, 0x28), p.search_state);
        assert_eq!(word(o, 0x2C), p.length);
    }
}

/// `0x544380`: a driver's or a pilot's seat: the agent's kind byte is none of 0, 6 and 7.
#[test]
fn fn_00544380_driver_seat() {
    let v = load(include_str!("fn_vectors/00544380.vec"), "0x00544380");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (44, 0));
    for c in ok {
        let kind = c.inputs[0][20];
        assert_eq!(u32::from(mercs2_ai::mind::is_driver_seat(kind)), c.output_u32(0), "case {} kind {kind}", c.index);
    }
}

/// `0x559EF0`: a place is out of bounds of the anchor. The exe answers 0 first when the anchor's distance `+0x7BC` is below
/// 0 (or NaN) or its flag byte `+0x7C4` has bit 1: the port's caller (`mercs2_engine::minds`, the `Own::anchor` it builds)
/// holds no [`mercs2_ai::place::Anchor`] then, so [`mercs2_ai::place::Anchor::forbids`] is the rest of the function.
#[test]
fn fn_00559ef0_anchor_forbids() {
    use mercs2_ai::place::Anchor;
    use mercs2_core::glam::Vec3;
    let v = load(include_str!("fn_vectors/00559ef0.vec"), "0x00559ef0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (125, 0));
    let (mut gated, mut walked) = (0, 0);
    for c in ok {
        let (pt, o2) = (&c.inputs[0], &c.inputs[2]);
        let f = |b: &[u8], off: usize| f32::from_bits(word(b, off));
        let dist = f(o2, 0x7BC);
        let exe = c.output_u32(0) as u8 != 0;
        if !(dist >= 0.0 && o2[0x7C4] & 2 == 0) {
            assert!(!exe, "case {}: the exe's early answer is 0", c.index);
            gated += 1;
            continue;
        }
        let anchor = Anchor { pos: Vec3::new(f(o2, 0x7A8), 0.0, f(o2, 0x7B0)), dist };
        assert_eq!(anchor.forbids(Vec3::new(f(pt, 0), 0.0, f(pt, 8))), exe, "case {}", c.index);
        walked += 1;
    }
    assert!(gated > 0 && walked > 0, "gated {gated} walked {walked}");
}

/// `0x57B8A0`: the place is to the left of the way he faces; the exe's arguments are three points (the front point, his
/// own, the place), the port's the two differences it takes of them.
#[test]
fn fn_0057b8a0_is_left_of() {
    use mercs2_core::glam::Vec3;
    let v = load(include_str!("fn_vectors/0057b8a0.vec"), "0x0057b8a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (249, 0));
    for c in ok {
        let f = |arg: usize, off: usize| f32::from_bits(word(&c.inputs[arg], off));
        // p1 `this` `[0]`, p2 `[1]`, the place `[2]`: x at 0 and z at 8 of each
        let way = Vec3::new(f(2, 0) - f(1, 0), 0.0, f(2, 8) - f(1, 8));
        let facing = Vec3::new(f(0, 0) - f(1, 0), 0.0, f(0, 8) - f(1, 8));
        let exe = c.output_u32(0) as u8 != 0;
        assert_eq!(mercs2_ai::mind::is_left_of(way, facing), exe, "case {}", c.index);
    }
}

/// `0x823C90`: the unit XZ direction of a heading, `(sin, 0, cos)` from the sine table.
#[test]
fn fn_00823c90_heading_dir() {
    let v = load(include_str!("fn_vectors/00823c90.vec"), "0x00823c90");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (180, 0));
    for c in ok {
        let d = mercs2_ai::avoidance::heading_dir(c.input_f32(0));
        let o = &c.outputs[0];
        for (i, want) in d.iter().enumerate() {
            assert_eq!(want.to_bits(), word(o, 4 * i), "case {} heading {} word {i}", c.index, c.input_f32(0));
        }
    }
}

/// `0x9EE780` (`_ftol2_sse`, `[0x19F9000]` = 1: the `cvttsd2si` path, which `AvoidBlock`'s `0x55CF60` takes): the truncation to
/// an integer, the integer indefinite `0x80000000` out of range.
#[test]
fn fn_009ee780_ftol2_sse() {
    let v = load(include_str!("fn_vectors/009ee780.vec"), "0x009ee780");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (123, 0));
    for c in ok {
        let x = c.input_f64(0);
        assert_eq!(mercs2_core::x86::cvttsd2si(x) as u32, c.output_u32(0), "case {} x {x}", c.index);
    }
}

/// `0x55AC80`: the follower's per-route setup: width from the body's box, the ignored entity, the look-ahead base and the
/// tension.
#[test]
fn fn_0055ac80_follower_setup() {
    use mercs2_ai::nav::{AgentBody, Cursor, Follower};
    use mercs2_core::glam::Vec3;
    let v = load(include_str!("fn_vectors/0055ac80.vec"), "0x0055ac80");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (143, 0));
    for c in ok {
        let (i, o) = (&c.inputs[0], &c.outputs[0]);
        let f = |off: usize| f32::from_bits(word(i, off));
        // the body's box: min `+0x2A0..+0x2A8`, max `+0x2AC..+0x2B4`; the entity `+0x27C`; the vehicle `+0x39C`
        let body = AgentBody {
            pos: Vec3::ZERO,
            quat: [0.0, 0.0, 0.0, 1.0],
            box_min: Vec3::new(f(0x2A0), f(0x2A4), f(0x2A8)),
            box_max: Vec3::new(f(0x2AC), f(0x2B0), f(0x2B4)),
            velocity: Vec3::ZERO,
        };
        let zero = Cursor { node: None, t: 0.0 };
        let mut fol = Follower {
            cursor: zero,
            ahead: zero,
            target: Vec3::ZERO,
            ahead_tangent: Vec3::ZERO,
            next_pos: Vec3::ZERO,
            cursor_tangent: Vec3::ZERO,
            cursor_point: Vec3::ZERO,
            lateral: 0.0,
            distance: 0.0,
            tangent_dot: 0.0,
            target_dot: 0.0,
            reject_time: 0.0,
            cast_distance: 0.0,
            cast_timer: 0.0,
            repair_timer: 0.0,
            blocked: 0,
            ignore: 0,
            goal_entity: 0,
            base: 0.0,
            offset: 0.0,
            tension: 0.0,
            width: 0.0,
            flags: 0,
        };
        fol.setup(&body, word(i, 0x27C), word(i, 0x39C));
        assert!(same_bits(fol.width.to_bits(), word(o, 0x35C)), "case {} width", c.index);
        assert_eq!(fol.ignore, word(o, 0x33C), "case {} ignore", c.index);
        assert!(same_bits(fol.base.to_bits(), word(o, 0x344)), "case {} base", c.index);
        assert_eq!(fol.tension.to_bits(), word(o, 0x358), "case {} tension", c.index);
    }
}
