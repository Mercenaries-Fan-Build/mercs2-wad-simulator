//! The rotation routines several subsystems run on retail's data: the exe's own matrix → quaternion
//! (`FUN_008231D0`) and the two `d3dx9_36.dll` exports it imports for the way back,
//! `D3DXQuaternionNormalize` and `D3DXMatrixRotationQuaternion`. One home because the hibernation
//! grid, the audio listener and the physics bodies all run them.
//!
//! Matrices are D3D row-major `[f32; 16]`: element (row r, column c) at `4·r + c`, rows 0–2 the
//! basis, row 3 the translation.

/// `fld dword`: a float onto the x87 stack, exactly.
#[inline]
fn ld(x: f32) -> f64 {
    f64::from(x)
}

/// `fstp dword`: the x87 value stored as a float, rounded to nearest even.
#[inline]
fn st(x: f64) -> f32 {
    x as f32
}

const ONE: f32 = 1.0;
/// `f32 [0xBBB99C]` = 0.5 and `[0xBEAA2C]` = −0.0, `[0xDFDCA4]` = −0.5: `FUN_008231D0`'s constants.
const QUAT_HALF: f32 = 0.5;
const QUAT_NEG_ZERO: u32 = 0x8000_0000;
const QUAT_NEG_HALF: f64 = -0.5;
/// `i32 [0xCF28F4]` = {1, 2, 0}: `FUN_008231D0`'s next axis.
const QUAT_NEXT: [usize; 3] = [1, 2, 0];

/// `FUN_008231D0` (ESI = matrix, argument = out): the quaternion of a matrix's rotation, SSE with the square
/// root of `0x401740` (x87 `fsqrt`).
///
/// With trace t = (m00 + m11) + m22 above 0 (`comiss`, so not for NaN): s = sqrt(t + 1), w = f32(s·0.5),
/// k = 0.5 / f32(s), x = −0 − (m21 − m12)·k, y = −0 − (m02 − m20)·k, z = −0 − (m10 − m01)·k.
/// Otherwise i is the largest diagonal (1 when m11 > m00, then 2 when m22 > m_ii), j, k the next two (the
/// table `0xCF28F4`): s = sqrt(((m_ii + 1) − m_jj) − m_kk), q_i = f32(s·−0.5), r = 0.5 / f32(s),
/// w = (m_kj − m_jk)·r, q_j = −0 − (m_ji + m_ij)·r, q_k = −0 − (m_ki + m_ik)·r.
pub fn matrix_to_quaternion(m: &[f32; 16]) -> [f32; 4] {
    let at = |r: usize, c: usize| m[4 * r + c];
    let neg_zero = f32::from_bits(QUAT_NEG_ZERO);
    let t = (at(0, 0) + at(1, 1)) + at(2, 2);
    let mut q = [0.0f32; 4];
    if t > 0.0 {
        let s = ld(t + ONE).sqrt();
        q[3] = st(s * ld(QUAT_HALF));
        let k = QUAT_HALF / st(s);
        q[0] = neg_zero - (at(2, 1) - at(1, 2)) * k;
        q[1] = neg_zero - (at(0, 2) - at(2, 0)) * k;
        q[2] = neg_zero - (at(1, 0) - at(0, 1)) * k;
        return q;
    }
    let mut i = if at(1, 1) > at(0, 0) { 1 } else { 0 };
    if at(2, 2) > at(i, i) {
        i = 2;
    }
    let j = QUAT_NEXT[i];
    let k = QUAT_NEXT[j];
    let s = ld(((at(i, i) + ONE) - at(j, j)) - at(k, k)).sqrt();
    q[i] = st(s * QUAT_NEG_HALF);
    let r = QUAT_HALF / st(s);
    q[3] = (at(k, j) - at(j, k)) * r;
    q[j] = neg_zero - (at(j, i) + at(i, j)) * r;
    q[k] = neg_zero - (at(k, i) + at(i, k)) * r;
    q
}

/// `D3DXQuaternionNormalize` (`d3dx9_36.dll`; imported through IAT `0xB05650`, thunk `0x96BC7C`): the
/// SSE path, RSQRTSS of the pairwise sum `(x² + y²) + (z² + w²)` plus one Newton step,
/// `((3 − s·r²)·0.5)·r`. The CPU's RSQRTSS table is not reproduced; the correctly rounded reciprocal
/// square root stands in.
pub fn quaternion_normalize(q: [f32; 4]) -> [f32; 4] {
    let s2 = (q[0] * q[0] + q[1] * q[1]) + (q[2] * q[2] + q[3] * q[3]);
    let r = (1.0f64 / f64::from(s2).sqrt()) as f32;
    let kk = ((3.0f32 - s2 * (r * r)) * 0.5) * r;
    [q[0] * kk, q[1] * kk, q[2] * kk, q[3] * kk]
}

/// `D3DXMatrixRotationQuaternion` (`d3dx9_36.dll`; imported through IAT `0xB05640`, thunk `0x96BC82`):
/// the rotation of a quaternion for row vectors, rows 0–2, the x87 path: the doubled products in
/// `f32`, each element summed on the x87 stack and stored.
pub fn matrix_rotation_quaternion(q: [f32; 4]) -> [[f32; 3]; 3] {
    let [x, y, z, w] = q;
    let (x2, y2, z2) = (x + x, y + y, z + z);
    let (wx, wy, wz) = (w * x2, w * y2, w * z2);
    let (xx, xy, xz) = (x * x2, x * y2, x * z2);
    let (yy, yz, zz) = (y * y2, y * z2, z * z2);
    let d = f64::from;
    [
        [(1.0 - d(yy) - d(zz)) as f32, (d(xy) + d(wz)) as f32, (d(xz) - d(wy)) as f32],
        [(d(xy) - d(wz)) as f32, (1.0 - d(xx) - d(zz)) as f32, (d(yz) + d(wx)) as f32],
        [(d(xz) + d(wy)) as f32, (d(yz) - d(wx)) as f32, (1.0 - d(xx) - d(yy)) as f32],
    ]
}
