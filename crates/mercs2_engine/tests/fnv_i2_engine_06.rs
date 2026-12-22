//! Lane `i2_engine_06`: the exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors` from the spec
//! beside it) against the port's items in `havok/heli.rs` and `havok/tank.rs`. Every returned row of a vectors file is
//! compared bit for bit, except the rows the file marks `sse-two-nans` (the emulator and the processor differ there, so
//! such a row is not evidence) which are counted and left out.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, MarkKind, Vectors};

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

    /// Whether the row is one where the emulator's two-NaN rule is not the processor's: not compared.
    pub fn two_nans(v: &Vectors, c: &Case) -> bool {
        v.marks(c.index).iter().any(|m| m.kind == MarkKind::SseTwoNans)
    }

    /// Whether the row loads a signalling NaN with `fld m32`: the emulator keeps its bits, a processor quiets it.
    pub fn snan_load(v: &Vectors, c: &Case) -> bool {
        v.marks(c.index).iter().any(|m| m.kind == MarkKind::X87SignallingLoad)
    }

    /// The 80-bit value x87 `fld m32` makes of an `f32`, as the ten bytes `st0` is captured in (a NaN quieted, as the
    /// processor does).
    pub fn f80_of_f32(b: u32) -> [u8; 10] {
        let sign = (b >> 31) as u16;
        let (exp, frac) = ((b >> 23) & 0xFF, u64::from(b & 0x7F_FFFF));
        let (e, mant): (u16, u64) = match (exp, frac) {
            (0, 0) => (0, 0),
            (0, f) => {
                let msb = 63 - f.leading_zeros() as u16;
                (msb + 16383 - 149, f << (63 - msb))
            }
            (0xFF, 0) => (0x7FFF, 1 << 63),
            (0xFF, f) => (0x7FFF, (1 << 63) | (1 << 62) | (f << 40)),
            (x, f) => (x as u16 - 127 + 16383, (1 << 63) | (f << 40)),
        };
        let mut out = [0u8; 10];
        out[..8].copy_from_slice(&mant.to_le_bytes());
        out[8..].copy_from_slice(&((sign << 15) | e).to_le_bytes());
        out
    }

    /// Whether the port's `f32` and the exe's `st0` (ten bytes, compared whole) agree. Two allowances only, both from the lane
    /// brief: on a row that loads a signalling NaN, the top mantissa bit of a NaN is set on both sides (the emulator keeps
    /// the bits, the processor quiets them); and the NaN an invalid operation gives is `0xFFC00000` on x86 and `0x7FC00000`
    /// on this arm64 machine.
    pub fn same_st0(rust: u32, exe: &[u8], snan_row: bool) -> bool {
        let quiet = |mut b: [u8; 10]| {
            let m = u64::from_le_bytes(b[..8].try_into().expect("eight bytes"));
            if u16::from_le_bytes([b[8], b[9]]) & 0x7FFF == 0x7FFF && m & 0x3FFF_FFFF_FFFF_FFFF != 0 {
                b[..8].copy_from_slice(&(m | 1 << 62).to_le_bytes());
            }
            b
        };
        let Ok(got) = <[u8; 10]>::try_from(exe) else { return false };
        let want = f80_of_f32(rust);
        want == got || (snan_row && quiet(want) == quiet(got)) || (got == f80_of_f32(0xFFC0_0000) && rust == 0x7FC0_0000)
    }
}

use mercs2_engine::havok::heli::rotor_speed;
use mercs2_engine::havok::{TankActor, TankProbe, TankTread};
use mercs2_formats::fn_vectors::Case;
use mercs2_physics::hkp::motion::Motion;
use mercs2_vehicle::heli::HeliActor;

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().expect("a word is 4 bytes"))
}

fn heli_actor(rotor: f32) -> HeliActor {
    HeliActor {
        inputs: [0.0; 4],
        climb: 0.0,
        rotor,
        spin: 0,
        state: 0,
        crashing: false,
        hit: false,
        ground_time: 0.0,
        air_time: 0.0,
        sway: [0.0; 2],
        drift: [0.0; 3],
        has_driver: false,
        record: [0.0; 20],
        kick_back: false,
        sway_params: [0.0; 5],
        hit_time: 0.0,
        rotor_height: 0.0,
        rest_check: false,
        flag_e5: false,
        guid: 0,
    }
}

/// `0x439250`, slot `+0x64` of the aircraft owner's vtable: the actor's rotor speed at `+0x3C` through the owner's `+0x140`,
/// 0.0 without an actor. Input 0 is the owner's buffer (its `+0x140` pointer), input 1 the actor's (null: no actor). The
/// function returns the float in `st0` (`movss` to the stack, `fld`), compared as the `f32` the 80-bit value came from.
/// Both branches (an actor, and `ecx_140: null`) are in the vectors. The 13 rows that load a signalling NaN take the
/// lane brief's quiet-bit rule.
#[test]
fn fn_00439250_heli_rotor_speed() {
    let v = support::load(include_str!("fn_vectors/00439250.vec"), "0x00439250");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 74);
    let (mut with_actor, mut without, mut snan_rows) = (0, 0, 0);
    for c in ok {
        let actor = &c.inputs[1];
        let rust = if actor.is_empty() {
            without += 1;
            rotor_speed(None)
        } else {
            with_actor += 1;
            rotor_speed(Some(&heli_actor(f32::from_bits(word(actor, 0x3C)))))
        };
        let snan = support::snan_load(&v, c);
        snan_rows += usize::from(snan);
        assert!(support::same_st0(rust.to_bits(), &c.outputs[1], snan), "case {}: rust {:#010x} exe st0 {:02x?}", c.index, rust.to_bits(), c.outputs[1]);
    }
    assert!(with_actor > 0 && without > 0 && snan_rows > 0, "an actor {with_actor}, none {without}, signalling-NaN rows {snan_rows}");
}

fn tank_actor(c: &Case) -> TankActor {
    let buf = &c.inputs[0];
    let mut probes = [TankProbe::default(); 6];
    for (k, p) in probes.iter_mut().enumerate() {
        let at = 0x48 + 0x80 * k;
        p.end = [f32::from_bits(word(buf, at)), f32::from_bits(word(buf, at + 4)), f32::from_bits(word(buf, at + 8))];
    }
    TankActor {
        throttle: 0.0,
        turn: 0.0,
        probes,
        engine: 0.0,
        engine_inertia: 0.0,
        curve: [[0.0; 2]; 4],
        engine_torque: 0.0,
        steer: 0.0,
        cast_index: 0,
        speed_ratio: 0.0,
        slope: 0.0,
        max_speed: 0.0,
        steer_speed: 0.0,
        steer_inertia: 0.0,
        steer_no_input: 0.0,
        mass: 0.0,
        volume: 0.0,
        engine_offset_y: 0.0,
        gravity_factor: 0.0,
        steer_loss: 0.0,
        hi_speed_grip: 0.0,
        ang_damp: [0.0; 3],
        tread: TankTread::default(),
    }
}

/// The body's motion from the entity buffer: the entity's `+0xD0` is the motion's origin, so the rotation's third column
/// (`+0x100`) is the motion's `+0x30`, the centre of mass now (`+0x130`) `+0x60`, the linear velocity (`+0x1A0`) `+0xD0` and
/// the angular (`+0x1B0`) `+0xE0`.
fn tank_body(b: &[u8]) -> Motion {
    let f = |at: usize| f32::from_bits(word(b, at));
    let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 0);
    m.rotation[2] = [f(0x100), f(0x104), f(0x108), 0.0];
    m.com1 = [f(0x130), f(0x134), f(0x138), 0.0];
    m.linear_velocity = [f(0x1A0), f(0x1A4), f(0x1A8), f(0x1AC)];
    m.angular_velocity = [f(0x1B0), f(0x1B4), f(0x1B8), 0.0];
    m
}

/// `0x455210`, slot 10 of the tank actor's vtable: the point velocity (`0x412710`, which the exe runs as it is) of the end
/// point of probe slot `a + 2b` along the body's third rotation column. Inputs: the actor buffer, `a`, `b`, the body buffer
/// (null: `ecx_18: null`, the 0.0 branch at `0x455221`). `a` is 0..1 and `b` 0..2 so that the slot is one of the six
/// probes; the six slots are all reached. The result is in `st0`.
#[test]
fn fn_00455210_tank_probe_point_speed() {
    let v = support::load(include_str!("fn_vectors/00455210.vec"), "0x00455210");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0);
    assert_eq!(ok.len(), 140);
    let (mut compared, mut skipped, mut no_body, mut slots) = (0, 0, 0, [false; 6]);
    for c in ok {
        if support::two_nans(&v, c) {
            skipped += 1;
            continue;
        }
        let (a, b) = (c.input_u32(1) as i32, c.input_u32(2) as i32);
        let actor = tank_actor(c);
        let body = if c.inputs[3].is_empty() { None } else { Some(tank_body(&c.inputs[3])) };
        no_body += usize::from(body.is_none());
        slots[(a + 2 * b) as usize] = true;
        let rust = actor.probe_point_speed(body.as_ref(), a, b).expect("the slot is one of the six probes");
        assert!(support::same_st0(rust.to_bits(), &c.outputs[2], support::snan_load(&v, c)), "case {} a {a} b {b}: rust {:#010x} exe st0 {:02x?}", c.index, rust.to_bits(), c.outputs[2]);
        compared += 1;
    }
    assert!(no_body > 0 && slots.iter().all(|&s| s), "no body {no_body}, slots {slots:?}");
    assert_eq!(skipped, 0, "compared {compared}");
}

/// `0x624690` on the rows that returned: code 0, `0x4F` and every code above `0x50` (the empty string: `eax` 0, the destination
/// untouched past its first byte). The other 673 rows of the vectors end `left` at the C runtime's `sprintf`: its first-use
/// path (`GetModuleHandleA` then a function pointer the harness's import table does not list, `0x77C6AEF0`) has no model, so
/// the strings of codes `1..=0x4E` and `0x50` are not run; [`token_text_strings_are_the_image_bytes_of_0x624690`] compares them
/// with the image's bytes instead.
#[test]
fn fn_00624690_token_text_empty_rows() {
    let v = support::load(include_str!("fn_vectors/00624690.vec"), "0x00624690");
    assert_eq!(v.cases.len(), 715);
    let (ok, other) = support::returned(&v);
    assert_eq!((ok.len(), other), (42, 673));
    for c in ok {
        let (code, value) = (c.input_u32(0), c.input_u32(1) as i32);
        let text = mercs2_engine::widget_pass::token_text(code, value);
        assert_eq!(text, "", "case {} code {code}", c.index);
        assert_eq!(c.output_u32(0) as usize, text.len(), "case {} length", c.index);
        let mut want = text.into_bytes();
        want.push(0);
        want.resize(0x44, 0xCD);
        assert_eq!(c.outputs[1], want, "case {} destination (the harness fills it with 0xCD)", c.index);
    }
}

/// The image's bytes `0xBBCAEC..0xBBCE5C` (read with `ghidra_read_bytes` on `pc-v10`).
const TOKEN_BYTES: &str = "5b626172256400005b307825303878005b726564000000005b677265656e00005b776869746500005b79656c6c6f77005b6374726c0000005b6e6575740000005b6f626a740000005b326e646f626a74000000005b626c69700000005b666c6167706d63000000005b666c6167616c6c696573005b666c61676368696e6100005b666c616770697261746573000000005b666c616767756572696c6c617300005b666c6167636976696c69616e0000005b666c61676f696c000000005b666c6167767a005b6f626a616374696f6e00005b6f626a646566656e6400005b6f626a64656c69766572005b6f626a64657374726f79005b6f626a6f7574706f7374005b6f626a76657269667900005b6f626a616374696f6e32005b6f626a646566656e6432005b6f626a64656c6976657279320000005b6f626a64657374726f7932000000005b6f626a6f7574706f737432000000005b6f626a76657269667932005b766568626f6174000000005b7665686d686561767900005b76656868656c69000000005b737570706c79005b7665686d6c6967687400005b616972737472696b6500005b766568636976696c69616e000000005b6675656c0000005b6675656c73696c6f0000005b636173680000005b636f6e74726163740000005b73686f700000005b636865636b30005b636865636b31005b696e64656e74005b6d6f76650000005b6c65667420737469636b005b61696d000000005b726967687420737469636b000000005b7a6f6f6d0000005b63726f756368005b626173680000005b6a756d700000005b686f6e6b0000005b72656c6f6164005b737072696e74005b736669726500005b73737769746368000000005b706669726500005b70737769746368000000005b706461000000005b706175736500005b737570706f7274000000005b616374696f6e005b636f6e6669726d000000005b63616e63656c005b6c2d737469636b206c6566740000005b6c2d737469636b20726967687400005b6c2d737469636b207570005b6c2d737469636b20646f776e0000005b722d737469636b206c6566740000005b722d737469636b20726967687400005b722d737469636b207570005b722d737469636b20646f776e0000005b64706164206c65667400005b64706164207269676874005b64706164207570000000005b6470616420646f776e0000";

/// The address of each code's string in `0x624690`'s switch, code `1` first (the decompile's `pcVar3` of each case): the
/// strings of codes `1..=0x4D` of [`mercs2_engine::widget_pass::token_text`] against the image's bytes there.
#[test]
fn token_text_strings_are_the_image_bytes_of_0x624690() {
    const ADDR: [u32; 0x4D] = [
        0xBBCAFC, 0xBBCB04, 0xBBCB0C, 0xBBCB14, 0xBBCB1C, 0xBBCB24, 0xBBCB2C, 0xBBCB34, 0xBBCB40, 0xBBCB48, 0xBBCB54, 0xBBCB60, 0xBBCB6C, 0xBBCB7C, 0xBBCB9C, 0xBBCBA8, 0xBBCB8C, 0xBBCBB0, 0xBBCBBC, 0xBBCBC8, 0xBBCBD4,
        0xBBCBE0, 0xBBCBEC, 0xBBCBF8, 0xBBCC04, 0xBBCC10, 0xBBCC20, 0xBBCC30, 0xBBCC40, 0xBBCC4C, 0xBBCC58, 0xBBCC64, 0xBBCC70, 0xBBCC78, 0xBBCC84, 0xBBCC90, 0xBBCCA0, 0xBBCCA8, 0xBBCCB4, 0xBBCCBC, 0xBBCCC8, 0xBBCCD0,
        0xBBCCD8, 0xBBCCE0, 0xBBCCE8, 0xBBCCF0, 0xBBCCFC, 0xBBCD04, 0xBBCD14, 0xBBCD1C, 0xBBCD24, 0xBBCD34, 0xBBCD2C, 0xBBCD3C, 0xBBCD44, 0xBBCD4C, 0xBBCD54, 0xBBCD60, 0xBBCD68, 0xBBCD74, 0xBBCD7C, 0xBBCD84, 0xBBCD90,
        0xBBCD98, 0xBBCDA4, 0xBBCDAC, 0xBBCDBC, 0xBBCDCC, 0xBBCDD8, 0xBBCDE8, 0xBBCDF8, 0xBBCE08, 0xBBCE14, 0xBBCE24, 0xBBCE30, 0xBBCE3C, 0xBBCE48,
    ];
    let bytes = mercs2_formats::fn_vectors::decode_hex(TOKEN_BYTES).expect("hex");
    let c_string = |at: u32| {
        let from = (at - 0xBBCAEC) as usize;
        let len = bytes[from..].iter().position(|&b| b == 0).expect("terminated");
        String::from_utf8(bytes[from..from + len].to_vec()).expect("ascii")
    };
    for (i, &at) in ADDR.iter().enumerate() {
        assert_eq!(mercs2_engine::widget_pass::token_text(i as u32 + 1, 0), c_string(at), "code {}", i + 1);
    }
    assert_eq!(c_string(0xBBCAEC), "[bar%d");
    assert_eq!(c_string(0xBBCAF4), "[0x%08x");
    assert_eq!(mercs2_engine::widget_pass::token_text(0x4E, -5), "[bar0");
    assert_eq!(mercs2_engine::widget_pass::token_text(0x4E, 50), "[bar50");
    assert_eq!(mercs2_engine::widget_pass::token_text(0x4E, 1000), "[bar100");
    assert_eq!(mercs2_engine::widget_pass::token_text(0x50, -1), "[0xffffffff");
}
