//! The job r2_shot_spread's item of `firing.rs` against the exe's own bytes: the test reads the vectors file that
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

    /// An invalid operation (infinity times zero, infinity minus infinity) gives `0xFFC00000` on any x86 processor; an arm64
    /// machine gives `0x7FC00000` for the same Rust. The two words compare equal here and nothing else is loosened.
    pub fn same_bits(exe: u32, port: u32) -> bool {
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }
}

use mercs2_combat::components::RuntimeWeaponProjectile;
use mercs2_combat::firing::scatter_decay;
use mercs2_combat::stats::WeaponScatter;
use support::{float, load, returned, same_bits, word};

/// `0x51A5C0`: the decay of a round's scatter and its clamp to `[ScatterMin, ScatterMax]`, for a weapon that is not a player's
/// (the aim-mode bounds are read through `0x520ED0` and the pool lookup `0x5857E0`, which these rows do not reach: the cached
/// record is current). Input 0 the `RuntimeWeaponProjectile` (`+0x3C` interval, `+0x48` scatter), 1 the weapon record, 2 the
/// scatter record (`+0x10` min, `+0x14` max, `+0x18` per shot), 3 dt, 4 the trigger held; output 0 the record after.
#[test]
fn fn_0051a5c0_scatter_decay_of_an_ai_weapon() {
    let v = load(include_str!("fn_vectors/0051a5c0.vec"), "0x0051a5c0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (91, 0));
    let (mut held, mut slack, mut low, mut high) = (0, 0, 0, 0);
    for c in ok {
        let (rwp_in, rec) = (&c.inputs[0], &c.inputs[2]);
        let scatter = WeaponScatter {
            low_skill_scatter: 0.0,
            center_bias: 0.0,
            aim_mode_min: 0.0,
            aim_mode_max: 0.0,
            min: float(rec, 0x10),
            max: float(rec, 0x14),
            per_shot: float(rec, 0x18),
        };
        let mut rwp = RuntimeWeaponProjectile { scatter: Some(scatter), interval: float(rwp_in, 0x3C), scatter_cur: float(rwp_in, 0x48), ..Default::default() };
        let (dt, is_held) = (float(&c.inputs[3], 0), word(&c.inputs[4], 0) != 0);
        scatter_decay(&mut rwp, dt, is_held, false, false);
        // the whole record: every word but the scatter is as it was given
        assert_eq!(c.outputs[0].len(), 0x60);
        for i in 0..0x18 {
            let exe = word(&c.outputs[0], i * 4);
            let port = if i * 4 == 0x48 { rwp.scatter_cur.to_bits() } else { word(rwp_in, i * 4) };
            assert!(same_bits(exe, port), "case {}: word {:#x}: {port:#x} against {exe:#x}", c.index, i * 4);
        }
        held += usize::from(is_held);
        low += usize::from(rwp.scatter_cur == scatter.min);
        high += usize::from(rwp.scatter_cur == scatter.max);
        slack += usize::from(rwp.scatter_cur != scatter.min && rwp.scatter_cur != scatter.max);
    }
    assert!(held > 10 && slack > 20 && low > 3 && high > 3, "held {held} slack {slack} at min {low} at max {high}");
}
