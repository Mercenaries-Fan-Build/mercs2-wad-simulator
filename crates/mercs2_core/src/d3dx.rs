//! The rotation routines several subsystems run on retail's data: the exe's own matrix → quaternion
//! (`FUN_008231D0`) and the two `d3dx9_36.dll` exports it imports for the way back,
//! `D3DXQuaternionNormalize` and `D3DXMatrixRotationQuaternion`. One home because the hibernation
//! grid, the audio listener and the physics bodies all run them. The matrix and vector exports
//! (`D3DXMatrixMultiply`, `D3DXVec3Transform*`, `D3DXVec4Transform`) and the exe's 4×4 inverse
//! (`FUN_00822390`) are here too, in the operation order of the SSE bodies the captures run, and the
//! exe's normalise (`FUN_00401630`) and look-at frame (`FUN_005211A0`), which the fire path and the
//! projectile flight share, and the look-from-to frame (`FUN_00825540`), which the AI's way repair and
//! wandering aim point share. The library's three axis rotations (`D3DXMatrixRotationX` / `Y` / `Z`) are here as
//! well.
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
/// `f32 [0xBBB99C]` = 0.5 and `[0xDFDCA4]` = −0.5: `FUN_008231D0`'s constants. `[0xBEAA2C]` = −0.0 is the minuend of
/// every `−0 − x` the body forms; [`neg_zero_minus`] is that subtraction.
const QUAT_HALF: f32 = 0.5;
const QUAT_NEG_HALF: f64 = -0.5;

/// `−0 − x` as the exe's `SUBSS` gives it (`FUN_008231D0` loads `−0.0` from `[0xBEAA2C]` as the minuend and subtracts
/// the product): for a number this is `−x`; for a NaN `x` SUBSS returns that NaN itself, quieted, with its sign kept.
/// A Rust `−0.0 − x` compiles to a sign flip, which flips the sign of a NaN `x`, so the NaN case is written out.
#[doc(hidden)]
pub fn neg_zero_minus(x: f32) -> f32 {
    if x.is_nan() {
        f32::from_bits(x.to_bits() | 0x0040_0000)
    } else {
        -x
    }
}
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
    let t = (at(0, 0) + at(1, 1)) + at(2, 2);
    let mut q = [0.0f32; 4];
    if t > 0.0 {
        let s = ld(t + ONE).sqrt();
        q[3] = st(s * ld(QUAT_HALF));
        let k = QUAT_HALF / st(s);
        q[0] = neg_zero_minus((at(2, 1) - at(1, 2)) * k);
        q[1] = neg_zero_minus((at(0, 2) - at(2, 0)) * k);
        q[2] = neg_zero_minus((at(1, 0) - at(0, 1)) * k);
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
    q[j] = neg_zero_minus((at(j, i) + at(i, j)) * r);
    q[k] = neg_zero_minus((at(k, i) + at(i, k)) * r);
    q
}

/// `rcpps(1.0)` of the CPU that ran the captures, as bits (`0x3F7FF000`). The instruction's table is
/// CPU-defined and every caller of `D3DXVec3TransformCoord` (import `0x96BC70`: the buoyancy action
/// `0x4597AC`, the grid builder `0x486511`, the frustum code `0x8573D2`) follows it with the same Newton
/// step, so the executable's result depends on the CPU. Measured by the water grid and frustum gates on
/// five captures
/// ([water grid spec §0](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/grid/grid_spec.md));
/// the physics gates pass with this value and with `0x3F80_0000` (buoyancy action spec §13). The user's
/// decision on which `rcpps` the port models is open.
pub const RCPPS_ONE_CAPTURE_CPU: u32 = 0x3F7F_F000;

/// The reciprocal estimate for every `D3DXVec3TransformCoord` user: [`RCPPS_ONE_CAPTURE_CPU`] at
/// `w = 1`, `f32(1/w)` elsewhere (the capture CPU's table was not read; a few ulp from it, which the
/// water grid's ill-conditioning turns into metres at the far row: grid spec §5, form (b)).
pub fn rcpps_estimate(w: f32) -> f32 {
    if w == 1.0 {
        f32::from_bits(RCPPS_ONE_CAPTURE_CPU)
    } else {
        1.0 / w
    }
}

/// `D3DXVec3TransformNormal(out, v, m)` (import `0x96BC76`, the SSE body the flying-winch capture's module
/// runs at `0x6CC9F5FE`): per lane (v.y·m[1] + v.x·m[0]) + v.z·m[2] over the rows of `m`, the x, y and z
/// lanes stored.
pub fn vec3_transform_normal(v: [f32; 3], m: &[f32; 16]) -> [f32; 3] {
    [0, 1, 2].map(|i| (v[1] * m[4 + i] + v[0] * m[i]) + v[2] * m[8 + i])
}

/// `D3DXVec3TransformCoord(out, v, m)` (import `0x96BC70`, the SSE body the flying-winch capture's module
/// runs at `0x6CC9D34A`): s = (v.y·m[1] + v.x·m[0]) + (v.z·m[2] + m[3]) per lane; r0 = rcpps(s);
/// inv = (r0 + r0) − (r0·s)·r0; out = inv.w·s, the x, y and z lanes stored. `rcpps_one` is the value
/// `rcpps` gives for 1.0 ([`RCPPS_ONE_CAPTURE_CPU`] for the port's own callers; a gate passes the value of
/// its table). For any other w the CPU's estimate is not modelled: r0 is `f32(1/w)`, then the same
/// Newton step, a departure of a few ulp from the capture CPU, whose table was not read
/// ([water grid spec §5](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/grid/grid_spec.md)).
/// A w that is zero or not finite is an error: the divide has no value.
pub fn vec3_transform_coord(v: [f32; 3], m: &[f32; 16], rcpps_one: u32) -> Result<[f32; 3], String> {
    vec3_transform_coord_with(v, m, |w| if w == 1.0 { f32::from_bits(rcpps_one) } else { 1.0 / w })
}

/// [`vec3_transform_coord`] with the CPU's `rcpps` as a function of w: `rcpps(w)` is the estimate the
/// instruction gives, and the Newton step follows. Used where a gate holds the estimates a capture's CPU
/// gave for particular w.
pub fn vec3_transform_coord_with(v: [f32; 3], m: &[f32; 16], rcpps: impl Fn(f32) -> f32) -> Result<[f32; 3], String> {
    let s = [0, 1, 2, 3].map(|i| (v[1] * m[4 + i] + v[0] * m[i]) + (v[2] * m[8 + i] + m[12 + i]));
    if s[3] == 0.0 || !s[3].is_finite() {
        return Err(format!("D3DXVec3TransformCoord (0x96BC70) with w = {} (0x{:08X}): no reciprocal", s[3], s[3].to_bits()));
    }
    let r0 = rcpps(s[3]);
    let inv = (r0 + r0) - (r0 * s[3]) * r0;
    Ok([inv * s[0], inv * s[1], inv * s[2]])
}

/// The identity, row-major.
pub const IDENTITY: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// `D3DXMatrixMultiply(out, a, b)` (import `0x96BC94`; the SSE body the captures' module runs at
/// `0x6CB5C5BF`): out = a·b with p_k = a_ik·b_kj, rows 0 and 3 summed pairwise `(p0 + p1) + (p2 + p3)`,
/// rows 1 and 2 left to right `((p0 + p1) + p2) + p3`
/// ([water grid spec §2.10](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/water_surface/grid/grid_spec.md)).
pub fn matrix_multiply(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for i in 0..4 {
        for j in 0..4 {
            let p = [0, 1, 2, 3].map(|k| a[4 * i + k] * b[4 * k + j]);
            out[4 * i + j] = if i == 0 || i == 3 { (p[0] + p[1]) + (p[2] + p[3]) } else { ((p[0] + p[1]) + p[2]) + p[3] };
        }
    }
    out
}

/// `D3DXVec4Transform(out, v, m)` (the SSE body the captures' module runs at `0x6CB5ECEB`): per lane `(v.w·m[3] + v.z·m[2]) + (v.y·m[1] + v.x·m[0])` over the rows of `m`.
pub fn vec4_transform(v: [f32; 4], m: &[f32; 16]) -> [f32; 4] {
    [0, 1, 2, 3].map(|c| (v[3] * m[12 + c] + v[2] * m[8 + c]) + (v[1] * m[4 + c] + v[0] * m[c]))
}

/// `[0xBEAAC0]` = 2⁻²³: [`matrix_inverse`]'s determinant floor.
const INVERSE_MIN_DET: f32 = f32::from_bits(0x3400_0000);

/// `FUN_00822390` (esi → edi), the exe's own 4×4 inverse by cofactors in the listing's operation order
/// (`0x822391..0x82254E` the determinant, `0x8225CA..0x822CA0` the cofactors); a determinant whose
/// magnitude is below 2⁻²³ (x87 `fabs`, `fcomi`) gives the identity, a NaN one goes on.
pub fn matrix_inverse(m: &[f32; 16]) -> [f32; 16] {
    let det = (((((m[0] * m[5] - m[1] * m[4]) * (m[10] * m[15] - m[11] * m[14]) - (m[9] * m[0] - m[8] * m[1]) * (m[6] * m[15] - m[7] * m[14]))
        + (m[13] * m[0] - m[12] * m[1]) * (m[6] * m[11] - m[7] * m[10]))
        + (m[9] * m[4] - m[8] * m[5]) * (m[2] * m[15] - m[3] * m[14]))
        - (m[13] * m[4] - m[12] * m[5]) * (m[2] * m[11] - m[3] * m[10]))
        + (m[13] * m[8] - m[12] * m[9]) * (m[2] * m[7] - m[3] * m[6]);
    if det.abs() < INVERSE_MIN_DET {
        return IDENTITY;
    }
    let r = 1.0 / det;
    // (((m[a]·m[b] − m[c]·m[d])·m[e] + (m[f]·m[g] − m[h]·m[i])·m[j]) + (m[k]·m[l] − m[n]·m[o])·m[p])·(1/det)
    let t = |i: [usize; 15]| {
        let x = (m[i[0]] * m[i[1]] - m[i[2]] * m[i[3]]) * m[i[4]];
        let x = x + (m[i[5]] * m[i[6]] - m[i[7]] * m[i[8]]) * m[i[9]];
        let x = x + (m[i[10]] * m[i[11]] - m[i[12]] * m[i[13]]) * m[i[14]];
        x * r
    };
    let mut o = [0.0f32; 16];
    o[0] = t([6, 11, 7, 10, 13, 7, 14, 6, 15, 9, 10, 15, 11, 14, 5]);
    o[4] = t([12, 7, 4, 15, 10, 8, 15, 12, 11, 6, 4, 11, 8, 7, 14]);
    o[8] = t([4, 9, 8, 5, 15, 12, 5, 4, 13, 11, 8, 13, 12, 9, 7]);
    o[12] = t([13, 10, 9, 14, 4, 5, 14, 13, 6, 8, 9, 6, 5, 10, 12]);
    o[1] = t([3, 10, 2, 11, 13, 2, 15, 3, 14, 9, 11, 14, 10, 15, 1]);
    o[5] = t([0, 15, 3, 12, 10, 11, 12, 8, 15, 2, 3, 8, 0, 11, 14]);
    o[9] = t([1, 8, 9, 0, 15, 13, 0, 1, 12, 11, 9, 12, 13, 8, 3]);
    o[13] = t([13, 2, 1, 14, 8, 1, 10, 9, 2, 12, 9, 14, 13, 10, 0]);
    o[2] = t([14, 3, 2, 15, 5, 6, 15, 7, 14, 1, 7, 2, 6, 3, 13]);
    o[6] = t([3, 12, 0, 15, 6, 7, 0, 4, 3, 14, 4, 15, 7, 12, 2]);
    o[10] = t([1, 12, 0, 13, 7, 4, 13, 5, 12, 3, 0, 5, 1, 4, 15]);
    o[14] = t([2, 5, 6, 1, 12, 6, 13, 14, 5, 0, 14, 1, 2, 13, 4]);
    o[3] = t([10, 7, 11, 6, 1, 11, 2, 10, 3, 5, 6, 3, 2, 7, 9]);
    o[7] = t([11, 0, 8, 3, 6, 8, 7, 11, 4, 2, 3, 4, 7, 0, 10]);
    o[11] = t([9, 0, 8, 1, 7, 8, 5, 9, 4, 3, 1, 4, 0, 5, 11]);
    o[15] = t([6, 1, 5, 2, 8, 5, 10, 6, 9, 0, 2, 9, 1, 10, 4]);
    o
}

/// A model of the `RSQRTSS` instruction (`D3DXQuaternionNormalize` runs it at `0x6CC9CA9B` in the library's mapped image):
/// `f32(1 / f32(√x))`. `RSQRTSS` is an approximation whose low bits differ between processor makes, as `RCPPS` does
/// ([`RCPPS_ONE_CAPTURE_CPU`]), so the original itself gave no single answer on every machine. This is the value the
/// harness's emulator gives, and with it the port's normalise equals the library's own output on every row that is evidence
/// of the 307 of `tests/fn_vectors/0096bc7c.vec` (review of lane `p2_ai_formats`, `qn_compare.txt`: 244 of 244 non-NaN rows
/// bit for bit, where the f64 root the port used before matched 219). No table of a particular processor is modelled.
pub fn rsqrtss(x: f32) -> f32 {
    1.0f32 / x.sqrt()
}

/// `D3DXQuaternionNormalize` (`d3dx9_36.dll`; imported through IAT `0xB05650`, thunk `0x96BC7C`): the
/// SSE path, RSQRTSS of the pairwise sum `(x² + y²) + (z² + w²)` plus one Newton step,
/// `((3 − s·r²)·0.5)·r` (library instructions `0x6CC9CA9B..0x6CC9CABF`), then four `f32` multiplies; no guard for a zero
/// sum (a zero quaternion gives `0xFFC00000` in all four words, a NaN component reaches all four). The root is
/// [`rsqrtss`].
pub fn quaternion_normalize(q: [f32; 4]) -> [f32; 4] {
    let s2 = (q[0] * q[0] + q[1] * q[1]) + (q[2] * q[2] + q[3] * q[3]);
    let r = rsqrtss(s2);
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

/// `FUN_008234C0` (EAX = q, ESI = out, arg = v), and the rotation of `FUN_00824D90`: `v` turned by `q` —
/// `D3DXQuaternionNormalize`, `D3DXMatrixRotationQuaternion`, row 3 set to (0, 0, 0, 1),
/// `D3DXVec3TransformNormal`.
pub fn rotate_by(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let m = matrix_rotation_quaternion(quaternion_normalize(q));
    vec3_transform_normal(
        v,
        &[m[0][0], m[0][1], m[0][2], 0.0, m[1][0], m[1][1], m[1][2], 0.0, m[2][0], m[2][1], m[2][2], 0.0, 0.0, 0.0, 0.0, 1.0],
    )
}

/// `fld dword` of the angle, `fsincos`, the two results each stored as a float (`[ebp-4]` the sine, `[ebp-8]` the
/// cosine), as the three rotation builders below open (`0x6CAB5A13..0x6CAB5A1A` and the same in the other two): `(sine,
/// cosine)`. The host's `f64` sine and cosine stand for the x87's, so their last bits are not evidence of the exe; an
/// infinite or NaN angle, and a magnitude of 2⁶³ or more (where `fsincos` leaves the stack as it is), are not modelled.
fn sine_cosine(angle: f32) -> (f32, f32) {
    let (s, c) = ld(angle).sin_cos();
    (st(s), st(c))
}

/// The matrix `D3DXMatrixRotationX` writes from its stored sine `s` and cosine `c` (`0x6CAB5A1C..0x6CAB5A5D`): rows
/// `(1, 0, 0, 0)`, `(0, c, s, 0)`, `(0, −s, c, 0)` (`fchs`), `(0, 0, 0, 1)`.
pub fn rotation_x_from_sine_cosine(s: f32, c: f32) -> [f32; 16] {
    [1.0, 0.0, 0.0, 0.0, 0.0, c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// The matrix `D3DXMatrixRotationY` writes from its stored sine and cosine (`0x6CAB5ABC..0x6CAB5AFF`): rows
/// `(c, 0, −s, 0)` (`fchs`), `(0, 1, 0, 0)`, `(s, 0, c, 0)`, `(0, 0, 0, 1)`.
pub fn rotation_y_from_sine_cosine(s: f32, c: f32) -> [f32; 16] {
    [c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// The matrix `D3DXMatrixRotationZ` writes from its stored sine and cosine (`0x6CAB5B5E..0x6CAB5B9F`): rows
/// `(c, s, 0, 0)`, `(−s, c, 0, 0)` (`fchs`), `(0, 0, 1, 0)`, `(0, 0, 0, 1)`.
pub fn rotation_z_from_sine_cosine(s: f32, c: f32) -> [f32; 16] {
    [c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `D3DXMatrixRotationX(out, angle)` (`d3dx9_36.dll`; thunk `0x96BC88`, IAT `0xB0564C`; the library's body
/// `0x6CAB59F9` as the captured process mapped it, through its dispatch slot `0x6CCAF0C4`): the rotation of `angle`
/// radians about X for row vectors.
pub fn matrix_rotation_x(angle: f32) -> [f32; 16] {
    let (s, c) = sine_cosine(angle);
    rotation_x_from_sine_cosine(s, c)
}

/// `D3DXMatrixRotationY(out, angle)` (thunk `0x96BC8E`, IAT `0xB05628`; body `0x6CAB5A99`, slot `0x6CCAF0C8`): the
/// rotation of `angle` radians about Y for row vectors.
pub fn matrix_rotation_y(angle: f32) -> [f32; 16] {
    let (s, c) = sine_cosine(angle);
    rotation_y_from_sine_cosine(s, c)
}

/// `D3DXMatrixRotationZ(out, angle)` (thunk `0x96BC9A`, IAT `0xB05630`; body `0x6CAB5B3B`, slot `0x6CCAF0CC`): the
/// rotation of `angle` radians about Z for row vectors.
pub fn matrix_rotation_z(angle: f32) -> [f32; 16] {
    let (s, c) = sine_cosine(angle);
    rotation_z_from_sine_cosine(s, c)
}

/// `D3DXMatrixScaling` (`d3dx9_36.dll`, import thunk `0x96BCA6`): the identity
/// with `sx`, `sy`, `sz` on the diagonal.
pub fn matrix_scaling(sx: f32, sy: f32, sz: f32) -> [f32; 16] {
    [sx, 0.0, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, 0.0, sz, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// `FUN_00401630` (edi = v, esi = out): `v` over its length, the length the x87 root (`FUN_00401740`) of
/// `(x² + y²) + z²` stored as a float, then `1 / length` in `f32`; zero when the root compares equal to 0
/// (`fucompi`, so a NaN divides).
pub fn normalize(v: [f32; 3]) -> [f32; 3] {
    let root = ld((v[0] * v[0] + v[1] * v[1]) + v[2] * v[2]).sqrt();
    if root == 0.0 {
        return [0.0; 3];
    }
    let inverse = ONE / st(root);
    [v[0] * inverse, inverse * v[1], inverse * v[2]]
}

/// `FUN_005211A0(out, up, position)` (eax = direction): the frame at `position` looking along the
/// direction `d`. Row 2 is [`normalize`]`(d)` = n; row 0 is `c = up × d` (the raw direction, `0x5211BD`–
/// `0x521221`) over its length, the x87 root of `(c.x² + c.z²) + c.y²` stored as a float and `1 / length`
/// in `f32`, or zero when the root is 0; row 1 is `n × row 0`; row 3 is the position (copied through
/// `fld` / `fstp`); the fourth column is (0, 0, 0, 1).
pub fn look_at(d: [f32; 3], up: [f32; 3], position: [f32; 3]) -> [f32; 16] {
    let n = normalize(d);
    let cx = up[1] * d[2] - up[2] * d[1];
    let cz = up[0] * d[1] - d[0] * up[1];
    let cy = d[0] * up[2] - up[0] * d[2];
    let root = ld((cx * cx + cz * cz) + cy * cy).sqrt();
    let r = if root == 0.0 {
        [0.0; 3]
    } else {
        let inverse = ONE / st(root);
        [inverse * cx, inverse * cy, inverse * cz]
    };
    let u = [n[1] * r[2] - r[1] * n[2], r[0] * n[2] - r[2] * n[0], n[0] * r[1] - n[1] * r[0]];
    [r[0], r[1], r[2], 0.0, u[0], u[1], u[2], 0.0, n[0], n[1], n[2], 0.0, position[0], position[1], position[2], ONE]
}

/// `f32 [0xB977F8]` = 1e-4 and `[0xDFDB5C]` = −1.0: [`aim_matrix`]'s constants.
const AIM_TINY: f32 = f32::from_bits(0x38D1_B717);
const AIM_UP_VERTICAL: f32 = -1.0;

/// `0x825540` (eax = `to`, arguments the output and `from`; `ret 8`): the frame at `from` that looks along `to − from`, as
/// the D3D row-major 4×4 the exe writes. The direction is the difference over its length (the root `0x401740` at 53 bits,
/// stored as a float; zero when the root is exactly 0); with its squared length under 1e-4 the frame is the identity, else
/// row 0 is [`normalize`] (`0x401630`) of `(u·z − y·0, x·0 − z·v, y·v − u·x)` for `(u, v)` = `(1, 0)`, or `(0, −1)` when
/// `x² + z²` is under 1e-4, row 2 the direction and row 1 row 2 × row 0. Row 3 is `from`, the fourth column `(0, 0, 0, 1)`.
pub fn aim_matrix(to: [f32; 3], from: [f32; 3]) -> [f32; 16] {
    let (dz, dy, dx) = (to[2] - from[2], to[1] - from[1], to[0] - from[0]);
    let len = ld(dz * dz + dy * dy + dx * dx).sqrt();
    let [x, y, z] = if len == 0.0 {
        [0.0; 3]
    } else {
        let k = ONE / st(len);
        [k * dx, dy * k, dz * k]
    };
    let mut m = [0.0f32; 16];
    m[12..15].copy_from_slice(&from);
    m[15] = ONE;
    if AIM_TINY > y * y + x * x + z * z {
        m[0] = ONE;
        m[5] = ONE;
        m[10] = ONE;
        return m;
    }
    let (u, v) = if AIM_TINY > x * x + z * z { (0.0, AIM_UP_VERTICAL) } else { (ONE, 0.0) };
    let r = normalize([u * z - y * 0.0, x * 0.0 - z * v, y * v - u * x]);
    m[0..3].copy_from_slice(&r);
    m[4] = r[2] * y - r[1] * z;
    m[5] = z * r[0] - r[2] * x;
    m[6] = r[1] * x - y * r[0];
    m[8..11].copy_from_slice(&[x, y, z]);
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The scaling matrix is the identity with the diagonal set.
    #[test]
    fn scaling_sets_the_diagonal() {
        let m = matrix_scaling(2.0, 3.0, 4.0);
        assert_eq!(m, [2.0, 0.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
    }

    /// 1e8 in f32 is a multiple of 8, so adding or subtracting 1 to it is lost: the order of the four
    /// terms shows in the result.
    const BIG: f32 = 1.0e8;

    #[test]
    fn matrix_multiply_sums_rows_0_and_3_pairwise_and_rows_1_and_2_left_to_right() {
        // Column 0 of b is (1, 1, 1, 1); each row of a is (BIG, 1, -BIG, 1).
        let mut a = [0.0f32; 16];
        for r in 0..4 {
            a[4 * r..4 * r + 4].copy_from_slice(&[BIG, 1.0, -BIG, 1.0]);
        }
        let mut b = [0.0f32; 16];
        for r in 0..4 {
            b[4 * r] = 1.0;
        }
        let o = matrix_multiply(&a, &b);
        // pairwise: (BIG + 1) + (-BIG + 1) = BIG + -BIG = 0; left to right: ((BIG + 1) + -BIG) + 1 = 1.
        assert_eq!([o[0], o[4], o[8], o[12]], [0.0, 1.0, 1.0, 0.0]);
    }

    #[test]
    fn matrix_multiply_by_the_identity_is_exact() {
        let m: [f32; 16] = core::array::from_fn(|i| (i as f32) * 0.37 - 2.0);
        assert_eq!(matrix_multiply(&m, &IDENTITY), m);
        assert_eq!(matrix_multiply(&IDENTITY, &m), m);
    }

    #[test]
    fn vec4_transform_sums_w_and_z_then_y_and_x() {
        // Column 0 of m is (BIG, 1, -BIG, 1) from row 0 to row 3; v = (1, 1, 1, 1).
        let mut m = [0.0f32; 16];
        m[0] = BIG;
        m[4] = 1.0;
        m[8] = -BIG;
        m[12] = 1.0;
        // (w·m12 + z·m8) + (y·m4 + x·m0) = (1 - BIG) + (1 + BIG) = -BIG + BIG = 0; x to w left to right gives 1.
        assert_eq!(vec4_transform([1.0; 4], &m)[0], 0.0);
    }

    #[test]
    fn transform_coord_divides_by_w_with_the_newton_step() {
        let mut m = IDENTITY;
        m[15] = 2.0;
        // r0 = 0.5, inv = (0.5 + 0.5) - (0.5·2)·0.5 = 0.5.
        assert_eq!(vec3_transform_coord([2.0, 4.0, 6.0], &m, RCPPS_ONE_CAPTURE_CPU).unwrap(), [1.0, 2.0, 3.0]);
        // w = 1 takes the CPU's value for 1.0: rcpps 0x3F7FF000 gives inv 0x3F7FFFFF.
        let inv = f32::from_bits(0x3F7F_FFFF);
        assert_eq!(vec3_transform_coord([1.0, 1.0, 1.0], &IDENTITY, 0x3F7F_F000).unwrap(), [inv; 3]);
    }

    #[test]
    fn transform_coord_refuses_a_w_with_no_reciprocal() {
        let mut m = IDENTITY;
        m[15] = 0.0;
        assert!(vec3_transform_coord([1.0, 1.0, 1.0], &m, RCPPS_ONE_CAPTURE_CPU).is_err());
        m[15] = f32::NAN;
        assert!(vec3_transform_coord([1.0, 1.0, 1.0], &m, RCPPS_ONE_CAPTURE_CPU).is_err());
    }

    #[test]
    fn matrix_inverse_of_a_diagonal_and_of_a_singular_matrix() {
        let mut m = IDENTITY;
        m[0] = 2.0;
        m[5] = 4.0;
        m[10] = 8.0;
        let mut want = IDENTITY;
        want[0] = 0.5;
        want[5] = 0.25;
        want[10] = 0.125;
        assert_eq!(matrix_inverse(&m), want);
        assert_eq!(matrix_inverse(&[0.0; 16]), IDENTITY);
    }
}
