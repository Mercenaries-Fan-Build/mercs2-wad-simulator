//! Gates of `mercs2_core::d3dx`'s matrix multiply, Vec4 transform and 4×4 inverse against executed bytes.
//!
//! `matmul.tsv` and `vec4.tsv` hold the results of the d3dx9 module's own SSE bodies in the capture
//! `20261103_new-game-first-mission-start` (`D3DXMatrixMultiply` at `0x6CB5C5BF`, `D3DXVec4Transform` at
//! `0x6CB5ECEB`, run by a packed-SSE interpreter over those bytes); `inverse.tsv` holds the results of the exe's
//! `FUN_00822390` run by the n10 emulator. Generator:
//! <https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/grid/d3dx_gate.py>.
//! Columns are f32 bit patterns, sixteen per matrix (row-major), four per vector.

use mercs2_core::d3dx::{matrix_inverse, matrix_multiply, vec4_transform};

fn rows<const N: usize>(text: &str, widths: [usize; N]) -> Vec<[Vec<f32>; N]> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| {
            let cols: Vec<&str> = l.split('\t').collect();
            assert_eq!(cols.len(), N, "columns in {l}");
            std::array::from_fn(|i| {
                let v: Vec<f32> = cols[i].split(' ').map(|h| f32::from_bits(u32::from_str_radix(h, 16).unwrap())).collect();
                assert_eq!(v.len(), widths[i]);
                v
            })
        })
        .collect()
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

fn m16(v: &[f32]) -> [f32; 16] {
    v.try_into().unwrap()
}

/// `D3DXMatrixMultiply` with every row summed left to right.
fn left_to_right(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    std::array::from_fn(|n| {
        let (i, j) = (n / 4, n % 4);
        a[4 * i] * b[j] + a[4 * i + 1] * b[4 + j] + a[4 * i + 2] * b[8 + j] + a[4 * i + 3] * b[12 + j]
    })
}

#[test]
fn matrix_multiply_equals_the_d3dx_body_on_every_row() {
    let t = rows(include_str!("../gate_data/d3dx/matmul.tsv"), [16, 16, 16]);
    assert_eq!(t.len(), 400);
    let mut left_differs = 0;
    for [a, b, out] in &t {
        let (a, b) = (m16(a), m16(b));
        assert_eq!(bits(&matrix_multiply(&a, &b)), bits(out), "a {a:?} b {b:?}");
        if bits(&left_to_right(&a, &b)) != bits(out) {
            left_differs += 1;
        }
    }
    // The control: the order of the body is visible in the table, a plain left-to-right sum fails rows.
    assert!(left_differs > 0, "no row separates the pairwise rows 0 and 3 from a left-to-right sum");
}

#[test]
fn vec4_transform_equals_the_d3dx_body_on_every_row() {
    let t = rows(include_str!("../gate_data/d3dx/vec4.tsv"), [4, 16, 4]);
    assert_eq!(t.len(), 400);
    for [v, m, out] in &t {
        let got = vec4_transform(v.as_slice().try_into().unwrap(), &m16(m));
        assert_eq!(bits(&got), bits(out), "v {v:?} m {m:?}");
    }
}

#[test]
fn matrix_inverse_equals_fun_00822390_on_every_row() {
    let t = rows(include_str!("../gate_data/d3dx/inverse.tsv"), [16, 16]);
    assert_eq!(t.len(), 400);
    let identities = t.iter().filter(|[_, out]| out[0] == 1.0 && out[1] == 0.0 && out[5] == 1.0).count();
    assert!(identities > 0, "no row takes the determinant floor");
    for [m, out] in &t {
        assert_eq!(bits(&matrix_inverse(&m16(m))), bits(out), "m {m:?}");
    }
}
