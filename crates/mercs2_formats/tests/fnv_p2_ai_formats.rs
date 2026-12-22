//! The lane p2_ai_formats' functions in `mercs2_formats` against the exe's own bytes: each test reads the vectors file
//! that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's item, and compares what the exe captured bit for bit.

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
}

use mercs2_formats::texture::runtime_material_flags;
use support::{load, returned};

/// `0x0084EE70`, `runtime_material_flags` (texture.rs:167): the on-disk material flags word to the runtime flags.
/// The spec draws the one input from 0..=0xFFFF, the width of the flags word the caller loads (the exe reads only bits
/// 0..11 of it, so no value above that range can differ). All 212 cases returned; the cases in the spec reach every
/// branch: the jump table's four entries (ecx & 7 = 1..4), the default (0, 5, 6, 7) and the masks at 0x84EEA2, 0x84EEAE
/// and 0x84EEBA.
#[test]
fn fn_0084ee70_runtime_material_flags() {
    let v = load(include_str!("fn_vectors/0084ee70.vec"), "0x0084ee70");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (212, 0));
    for c in ok {
        let flags = c.input_u32(0);
        assert!(flags <= 0xFFFF, "case {}: the flags word is 16 bits, the exe got {flags:#x}", c.index);
        let got = runtime_material_flags(flags as u16) as u32;
        let want = c.output_u32(0);
        assert_eq!(got, want, "case {}: flags {flags:#06x} exe {want:#010x} port {got:#010x}", c.index);
    }
}

/// `0x004EAEA0`, `unpack` (atmosphere_base.rs:262): the packed colour word's four bytes, low byte first, each times the
/// float32 1/255 at `0x00BAC8BC`, written to the four floats of `this`. Compared: the four floats the exe writes at
/// `this+0..+0xC`, bit for bit, for every returned case (75 of 75). Not compared (tested-part): EAX, EDX and ECX at the
/// return. They are scratch residue of the exe's code (EAX = byte 3, EDX = byte 2, ECX = the slot POP reloads); the port's
/// item returns the four floats and has no register results to set against them. The one instruction the cases cannot
/// reach, the FADD at `0x004EAEEF`, is behind a JGE that is always taken (the lane 3 sign test on a value 0..255).
#[test]
fn fn_004eaea0_unpack_colour() {
    use mercs2_formats::atmosphere_base::unpack;
    let v = load(include_str!("fn_vectors/004eaea0.vec"), "0x004eaea0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (75, 0));
    for c in ok {
        let word = c.input_u32(1);
        let got = unpack(word);
        let out = &c.outputs[2];
        for (k, g) in got.iter().enumerate() {
            let want = u32::from_le_bytes(out[4 * k..4 * k + 4].try_into().expect("four bytes"));
            assert_eq!(
                want,
                g.to_bits(),
                "case {}: word {word:#010x} lane {k}: exe {want:#010x} port {:#010x}",
                c.index,
                g.to_bits()
            );
        }
    }
}

/// `0x004E8920`, the HealthLow pick: the `HEALTH_LOW` arm of `RuntimeUnitList::draw_health` (unit_list.rs:160), which
/// the exe runs as its own function. The port's arm is inside `draw_health`, so the test calls `draw_health` with the
/// rule; the units are the indices, so the unit the port returns is the index the exe returns. The exe's game LCG step
/// (two steps, one draw) is the caller's `next` here: the test's closure takes the same two steps the exe takes, and the
/// final state the exe writes to `[0xDFCBAC]` is compared with the closure's state after the call, so a draw the port
/// made that the exe did not make, or the reverse, is a difference. 187 of 187 returned; the weights are a global at a
/// mapped address (the spec's header says why).
#[test]
fn fn_004e8920_health_low_pick() {
    use mercs2_formats::unit_list::{weighting::HEALTH_LOW, RuntimeUnitList};
    const MUL: u32 = 0x0019_660D;
    const ADD: u32 = 0x3C6E_F35F;
    let v = load(include_str!("fn_vectors/004e8920.vec"), "0x004e8920");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (187, 0));
    for c in ok {
        let n = c.input_u32(1) as usize;
        let health = c.input_f32(2);
        let weights: Vec<i32> = (0..n).map(|j| u32::from_le_bytes(c.inputs[3][4 * j..4 * j + 4].try_into().expect("four bytes")) as i32).collect();
        let total = weights.iter().map(|&w| w.max(1) as u32).sum();
        let list = RuntimeUnitList { units: (0..n as u32).collect(), weights, total };
        let mut state = c.input_u32(4);
        let mut next = || {
            let u = state.wrapping_mul(MUL).wrapping_add(ADD);
            let x = u.wrapping_mul(MUL).wrapping_add(ADD);
            state = x;
            (x & 0xFFFF_0000) | (u >> 16)
        };
        let got = list.draw_health(HEALTH_LOW, health, &mut next);
        let want = c.output_u32(0) as i32;
        match got {
            None => assert_eq!(want, -1, "case {}: the port has no unit, the exe returned {want}", c.index),
            Some(unit) => assert_eq!(unit as i32, want, "case {}: exe {want} port {unit}", c.index),
        }
        assert_eq!(
            state.to_le_bytes(),
            c.outputs[1][..],
            "case {}: [0xDFCBAC] after the call, exe {:02x?}",
            c.index,
            c.outputs[1]
        );
    }
}
