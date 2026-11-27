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

/// What `rcpps` gives for 1.0 in [`vec3_transform_coord`], as bits: exactly 1.0. The instruction is
/// an approximation whose value the CPU defines, and which body of the import runs is the D3DX build's
/// choice for the CPU, so the executable's result depends on both
/// ([spec §13](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/havok_contact/n10/buoyancy_action_spec.md));
/// `0x3F7F_F000` is the other value the gate tables cover.
pub const RCPPS_ONE: u32 = 0x3F80_0000;

/// `D3DXVec3TransformNormal(out, v, m)` (import `0x96BC76`, the SSE body the flying-winch capture's module
/// runs at `0x6CC9F5FE`): per lane (v.y·m[1] + v.x·m[0]) + v.z·m[2] over the rows of `m`, the x, y and z
/// lanes stored.
pub fn vec3_transform_normal(v: [f32; 3], m: &[f32; 16]) -> [f32; 3] {
    [0, 1, 2].map(|i| (v[1] * m[4 + i] + v[0] * m[i]) + v[2] * m[8 + i])
}

/// `D3DXVec3TransformCoord(out, v, m)` (import `0x96BC70`, the SSE body the flying-winch capture's module
/// runs at `0x6CC9D34A`): s = (v.y·m[1] + v.x·m[0]) + (v.z·m[2] + m[3]) per lane; r0 = rcpps(s);
/// inv = (r0 + r0) − (r0·s)·r0; out = inv.w·s, the x, y and z lanes stored. `rcpps_one` is the value
/// `rcpps` gives for 1.0 ([`RCPPS_ONE`]); a matrix whose s.w is not exactly 1.0 is an error, the
/// reciprocal of another value not being modelled.
pub fn vec3_transform_coord(v: [f32; 3], m: &[f32; 16], rcpps_one: u32) -> Result<[f32; 3], String> {
    let s = [0, 1, 2, 3].map(|i| (v[1] * m[4 + i] + v[0] * m[i]) + (v[2] * m[8 + i] + m[12 + i]));
    if s[3] != 1.0 {
        return Err(format!("D3DXVec3TransformCoord (0x96BC70) with w = {} (0x{:08X}): rcpps of a value other than 1.0 is not modelled", s[3], s[3].to_bits()));
    }
    let r0 = f32::from_bits(rcpps_one);
    let inv = (r0 + r0) - (r0 * s[3]) * r0;
    Ok([inv * s[0], inv * s[1], inv * s[2]])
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
