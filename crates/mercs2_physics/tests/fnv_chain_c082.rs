//! The job chain_c082's exe functions against the exe's own bytes. Each test reads the vectors file `mercs2_probe fn-vectors`
//! wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code run in the emulator on
//! the spec's cases), feeds the same inputs to the port's own item that does the function's work, and compares every
//! captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`
//! (a spec with `libraries:` also takes `--dump <memory dump>`).

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_physics::hkp::solver::{Accumulator, AccumulatorKind};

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

    /// The little-endian dword at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// A signalling single: exponent all ones, fraction not zero, top fraction bit clear.
    fn is_snan(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 && (w & 0x0040_0000) == 0
    }

    /// Whether any word of a row's inputs is a signalling NaN.
    pub fn snan_row(inputs: &[Vec<u8>]) -> bool {
        inputs.iter().any(|bytes| bytes.as_chunks::<4>().0.iter().any(|w| is_snan(u32::from_le_bytes(*w))))
    }

    /// The signalling-NaN rule (brief, "Signalling NaNs"): the harness keeps a signalling NaN's bits through `fld m32`, and
    /// the x87 quiets it at the load, as the port's `ld` does. On a row with a signalling-NaN input the top fraction bit of
    /// every NaN word is set on both sides before comparing; every other row compares bit for bit.
    pub fn quieted(w: u32) -> u32 {
        if (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 {
            w | 0x0040_0000
        } else {
            w
        }
    }

    /// The invalid-operation NaN (brief, "The NaN an invalid operation gives"): the exe's `0xFFC00000` and the arm64
    /// port's `0x7FC00000` for the same invalid operation compare equal; nothing else is loosened.
    pub fn same_word(port: u32, exe: u32) -> bool {
        port == exe || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// An accumulator from the 0x80-byte block the spec gives the exe (`+1` matrixIsIdentity, `+0x30` inverse inertia and
    /// mass, `+0x40` centre of mass, `+0x50`, `+0x60`, `+0x70` the rotation's columns).
    pub fn accumulator(b: &[u8]) -> Accumulator {
        let quad = |at: usize| [float(b, at), float(b, at + 4), float(b, at + 8), float(b, at + 12)];
        Accumulator {
            kind: AccumulatorKind::Dynamic { deactivation_class: 0 },
            matrix_is_identity: b[1] != 0,
            linear_velocity: [0.0; 4],
            angular_velocity: [0.0; 4],
            inv_inertia_and_mass: quad(0x30),
            sum_linear_velocity: quad(0x40),
            rotation: [quad(0x50), quad(0x60), quad(0x70)],
        }
    }

    pub fn vec3(b: &[u8]) -> [f32; 3] {
        [float(b, 0), float(b, 4), float(b, 8)]
    }

    /// Compare the three 0x30-byte rows the exe wrote with the port's `ChainRow`s, every word, after the NaN rules.
    pub fn compare_rows(case: u32, snan: bool, exe: &[u8], rows: &[mercs2_physics::hkp::chain::ChainRow; 3]) {
        let norm = |w: u32| if snan { quieted(w) } else { w };
        for (i, r) in rows.iter().enumerate() {
            let words = [
                r.lin[0], r.lin[1], r.lin[2], r.rhs, r.ang_a[0], r.ang_a[1], r.ang_a[2], r.inv_k, r.ang_b[0], r.ang_b[1], r.ang_b[2], r.k,
            ];
            for (j, x) in words.iter().enumerate() {
                let at = 0x30 * i + 4 * j;
                let (port, exe_w) = (norm(x.to_bits()), norm(word(exe, at)));
                assert!(same_word(port, exe_w), "case {case}: row {i} word {j} (+{at:#x}): port {port:#010x}, exe {exe_w:#010x}");
            }
        }
    }
}

use mercs2_physics::hkp::chain::{link_record, link_rows};
use support::{accumulator, compare_rows, float, load, returned, snan_row, vec3};

/// `0x00A18A20`, cdecl `(pivotA, pivotB, query, out)`: a link's three rows. The port's item is `chain::link_rows`; the
/// query's `+0x1C` is its `inv_dt`, `+0x20` its `virt`. Every returned row compares the 0x90 bytes the exe wrote (the three
/// rows' axis, rhs, angular rows, `q+0x20 / K` and K) against the port's rows, both accumulators' identity branches
/// included. Spec control word `0x027F` (the physics step runs on the main thread: `READ_PHYSICS_THREAD.md`).
#[test]
fn fn_00a18a20_link_rows() {
    let v = load(include_str!("fn_vectors/00a18a20.vec"), "0x00a18a20");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    assert_eq!(ok.len(), 736);
    let (mut idle_a, mut idle_b, mut full) = (0, 0, 0);
    for c in ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (6, 1), "case {}: pa, pb, q, rows (the fill), acc_a, acc_b in; rows out", c.index);
        let (pa, pb, q) = (vec3(&c.inputs[0]), vec3(&c.inputs[1]), &c.inputs[2]);
        let (a, b) = (accumulator(&c.inputs[4]), accumulator(&c.inputs[5]));
        idle_a += usize::from(a.matrix_is_identity);
        idle_b += usize::from(b.matrix_is_identity);
        full += usize::from(!a.matrix_is_identity && !b.matrix_is_identity);
        let rows = link_rows(&a, &b, pa, pb, float(q, 0x1C), float(q, 0x20));
        compare_rows(c.index, snan_row(&c.inputs), &c.outputs[0], &rows);
    }
    assert!(idle_a > 0 && idle_b > 0 && full > 0, "both identity branches of both bodies are reached ({idle_a} {idle_b} {full})");
}

/// `0x00A23D10`, cdecl `(pivotA, pivotB, maxErrorDistance, query, out)`: a link's record, `0xA18A20`'s rows and, when the
/// rhs vector is longer than maxErrorDistance · `q+0x1C`, the rows again on the pivots drawn toward the centres of mass.
/// The port's item is `chain::link_record`. Every returned row compares the 0x90 bytes the exe wrote. The spec runs the exe's
/// `_CIsqrt` through the dump's msvcr80 (control word `0x027F`, the physics main thread).
#[test]
fn fn_00a23d10_link_record() {
    let v = load(include_str!("fn_vectors/00a23d10.vec"), "0x00a23d10");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    assert_eq!(ok.len(), 800);
    let (mut drawn, mut kept) = (0, 0);
    for c in ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (7, 1), "case {}: pa, pb, max, q, rows (the fill), acc_a, acc_b in; rows out", c.index);
        let (pa, pb, max, q) = (vec3(&c.inputs[0]), vec3(&c.inputs[1]), float(&c.inputs[2], 0), &c.inputs[3]);
        let (a, b) = (accumulator(&c.inputs[5]), accumulator(&c.inputs[6]));
        let (inv_dt, virt) = (float(q, 0x1C), float(q, 0x20));
        let rows = link_record(&a, &b, pa, pb, max, inv_dt, virt);
        let plain = link_rows(&a, &b, pa, pb, inv_dt, virt);
        if rows == plain {
            kept += 1;
        } else {
            drawn += 1;
        }
        compare_rows(c.index, snan_row(&c.inputs), &c.outputs[0], &rows);
    }
    assert!(drawn > 0 && kept > 0, "both branches of the compare at 0xA23DA6 are reached (drawn {drawn}, kept {kept})");
}
