//! hkpInertiaTensorComputer (`0x94BC10` → `0x94BAF0` → `0x94AF80`): the sphere arm (`0x9465C0`), the capsule arm
//! (`0x949B80`) and the convex vertices arm (`0x948870`). x87 code: `f64` between stores, [`super::x87`].
//!
//! Departure: the capsule's rotation uses the host's `f64` sin, cos and acos for the x87's (equal for the cable's axis).

use super::geometry::{convex_geometry, ConvexGeometry, Fpu};
use super::shape::{CapsuleShape, ConvexVerticesShape, SphereShape};
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, st};
use std::ops::{Index, IndexMut};

/// A 3×4 matrix as the exe stores one: three rows of four floats (for a rotation, its three columns).
pub type Mat34 = [[f32; 4]; 3];

/// `hkpMassProperties` (0x50 bytes): `+0` volume, `+4` mass, `+0x10` centre of mass, `+0x20` inertia tensor. The copy
/// constructor `0x94BD10` moves every float but the words at `+8` and `+0xC`, which the type does not hold.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MassProperties {
    pub volume: f32,
    pub mass: f32,
    pub com: [f32; 4],
    pub inertia: Mat34,
}

/// `hkpMassElement` (0x90 bytes): the properties (`+0`) and the transform they are placed by (`+0x50`: rotation, then
/// the translation at `+0x80`). The exe's constructor `0x94BD90` zeroes it and sets the rotation's diagonal to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Element {
    mp: MassProperties,
    rotation: Mat34,
    translation: [f32; 4],
}

impl Element {
    /// `0x94BD90` (ECX = the element): every float of the properties and the transform 0 (the words at `+8` and `+0xC`
    /// are not written), then the rotation's diagonal (`+0x50`, `+0x64`, `+0x78`) 1.
    fn new() -> Self {
        Element { mp: MassProperties::default(), rotation: IDENTITY, translation: [0.0; 4] }
    }
}

/// qword `[0xBEA940]`.
const HALF: f64 = 0.5;
/// qword `[0xB5AD10]`: 4π/3 as a float.
const SPHERE_VOLUME: f64 = f64::from_bits(0x4010_C152_4000_0000);
/// qword `[0xB59660]`: π as a float.
const PI_FLOAT: f64 = f64::from_bits(0x4009_21FB_6000_0000);
/// qword `[0xBEA9F8]`.
const THREE: f64 = 3.0;
/// qword `[0xBEB478]`.
const QUARTER: f64 = 0.25;
/// qwords `[0xB5AD40]` and `[0xB5AD38]`: the hemispheres' centres of mass, ±3/8 of the radius from their base.
const HEMISPHERE_UP: f64 = 0.375;
const HEMISPHERE_DOWN: f64 = -0.375;
/// qword `[0xB579F0]`: 2/5 as a float.
const TWO_FIFTHS: f64 = f64::from_bits(0x3FD9_9999_A000_0000);
/// f32 `[0xB1499C]`: a hemisphere's inertia about its sphere's centre is half the sphere's.
const HEMISPHERE_SHARE: f32 = 0.5;
/// qword `[0xB11B90]`: 0.99999 as a float; an axis closer than this to z is taken as z.
const NEAR_Z: f64 = f64::from_bits(0x3FEF_FFEB_0000_0000);
/// f32 `[0xB9285C]`: π.
const PI_F32: f32 = f32::from_bits(0x4049_0FDB);

const IDENTITY: Mat34 = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];

fn get(m: &Mat34, k: usize) -> f64 {
    ld(m[k / 4][k % 4])
}

/// `0x894390` (`this` = the matrix, the factor): each of the twelve floats times the factor. All twelve are x87 `FMUL`s
/// (`0x894398`, `0x8943A1`..`0x8943EE`: `FMULP ST2`, `FMUL ST1`, `FMUL [ECX+0x20..0x2C]`), each stored as a float
/// (`FSTP dword`): [`fmul`] keeps the larger significand of two NaNs, as the exe does.
fn scale(m: &mut Mat34, s: f32) {
    for row in m.iter_mut() {
        for v in row.iter_mut() {
            *v = st(fmul(ld(*v), ld(s)));
        }
    }
}

/// `0x9469E0` (EAX = the properties, the factor): the mass and the inertia times the factor.
fn scale_properties(mp: &mut MassProperties, s: f32) {
    // `fmul`: with a NaN factor and a NaN mass the exe keeps the larger significand (the x87 rule, [`super::x87::nan`]); a
    // plain `*` keeps the first operand.
    mp.mass = st(fmul(ld(s), ld(mp.mass)));
    scale(&mut mp.inertia, s);
}

/// `0x88EB30`: `v` by the rotation `r` (its rows the columns): ((c0·x + c1·y) + c2·z), w 0.
fn rotate(r: &Mat34, v: [f32; 4]) -> [f32; 4] {
    let (x, y, z) = (ld(v[0]), ld(v[1]), ld(v[2]));
    let lane = |i: usize| st((get(r, i) * x + get(r, 4 + i) * y) + get(r, 8 + i) * z);
    [lane(0), lane(1), lane(2), 0.0]
}

/// `0x88EA10`: the point `p` by the transform (rotation `r`, translation `t`): the rotation's sum, then + t, w 0.
fn transform_point(r: &Mat34, t: [f32; 4], p: [f32; 4]) -> [f32; 4] {
    let (x, y, z) = (ld(p[0]), ld(p[1]), ld(p[2]));
    let lane = |i: usize| st(((get(r, i) * x + get(r, 4 + i) * y) + get(r, 8 + i) * z) + ld(t[i]));
    [lane(0), lane(1), lane(2), 0.0]
}

/// The row loop of `0x8945F0` and `0x894500`: row `c` (three floats) times the matrix `m` (rows of four), with the
/// exe's grouping per column: ((c0·m00 + c1·m10) + c2·m20), ((c1·m11 + c0·m01) + c2·m21), ((c0·m02 + c1·m12) +
/// c2·m22); w 0. Each product and sum is the x87's (`fmul`, `fadd`): where two NaNs meet, the exe keeps the one with the
/// larger significand ([`super::x87::nan`]), which a plain `*` or `+` does not.
fn row_times(c: [f32; 3], m: &Mat34) -> [f32; 4] {
    let (c0, c1, c2) = (ld(c[0]), ld(c[1]), ld(c[2]));
    let a = |j: usize, k: usize| ld(m[j][k]);
    [
        st(fadd(fadd(fmul(c0, a(0, 0)), fmul(c1, a(1, 0))), fmul(c2, a(2, 0)))),
        st(fadd(fadd(fmul(c1, a(1, 1)), fmul(c0, a(0, 1))), fmul(c2, a(2, 1)))),
        st(fadd(fadd(fmul(c0, a(0, 2)), fmul(c1, a(1, 2))), fmul(c2, a(2, 2)))),
        0.0,
    ]
}

/// `0x8945F0` (`this` = the result, the matrix `a`, the matrix `b`): `b` transposed (`0x893AD0`), each of its rows (rows 2,
/// 1, 0) times `a` ([`row_times`]), rows of four with w 0.
pub fn transposed_times(a: &Mat34, b: &Mat34) -> Mat34 {
    let mut out = [[0.0f32; 4]; 3];
    for k in (0..3).rev() {
        out[k] = row_times([b[0][k], b[1][k], b[2][k]], a);
    }
    out
}

/// `0x894770` (`this` = the tensor, the transform): the tensor into the transform's frame. `0x8945F0`: the rotation
/// transposed (`0x893AD0`), each of its rows times the tensor (rows 2, 1, 0); then `0x894500`: each row of that times
/// the rotation.
fn rotate_tensor(l: &Mat34, r: &Mat34) -> Mat34 {
    let tmp = transposed_times(l, r);
    let mut out = [[0.0f32; 4]; 3];
    for k in (0..3).rev() {
        out[k] = row_times([tmp[k][0], tmp[k][1], tmp[k][2]], r);
    }
    out
}

/// `0x8946F0` (`this` = the matrix, the matrix `m`): `this` replaced by `m` times `this`. `0x894500` (called with `this`
/// first and `m` second) forms each row of `m` times `this` ([`row_times`]) in a stack temporary, and the twelve floats
/// are then copied back into `this`, each loaded and stored (`FLD`, `FSTP` `0x89470A`..`0x89475A`).
pub fn multiply_in_place(this: &mut Mat34, m: &Mat34) {
    let mut out = [[0.0f32; 4]; 3];
    for k in (0..3).rev() {
        out[k] = row_times([m[k][0], m[k][1], m[k][2]], this);
    }
    for (row, new) in this.iter_mut().zip(out.iter()) {
        for (v, n) in row.iter_mut().zip(new.iter()) {
            *v = st(ld(*n));
        }
    }
}

/// `0x946890(v, m, I)`: the tensor shifted by the mass `m` at `v` toward its centre of mass: the diagonal less
/// m·(the other two squared), the products more m·(their two); each written to both of its places.
///
/// Every operation is an x87 one (`0x94689E`..`0x946932`: `FMULP`, `FADDP`, `FSUBRP`, `FMUL`, `FADD`, `FSUBR`), stored as
/// a float where the exe stores one, so [`fmul`], [`fadd`], [`fsub`] keep the larger significand of two NaNs. The
/// diagonal: t − ((a² + b²)·m) (`FSUBRP` `0x9468B6`, `FSUBR [EAX+0x14]` `0x9468CF`, `FSUBR [EAX+0x28]` `0x9468E8`); the
/// products: ((x·m)·y) + t01 (`0x9468EE`..`0x9468F5`), ((m·y)·z) + t12 (`0x946906`..`0x94690E`), ((m·z)·x) + t20
/// (`0x94691F`..`0x946924`). `0x9470B0` inlines this body (`0x947148`..`0x9471E2`).
fn shift_to_center(v: [f32; 4], m: f32, t: &mut Mat34) {
    let (x, y, z, m) = (ld(v[0]), ld(v[1]), ld(v[2]), ld(m));
    t[0][0] = st(fsub(ld(t[0][0]), fmul(fadd(fmul(z, z), fmul(y, y)), m)));
    t[1][1] = st(fsub(ld(t[1][1]), fmul(fadd(fmul(z, z), fmul(x, x)), m)));
    t[2][2] = st(fsub(ld(t[2][2]), fmul(fadd(fmul(y, y), fmul(x, x)), m)));
    let xy = st(fadd(fmul(fmul(x, m), y), ld(t[0][1])));
    t[0][1] = xy;
    t[1][0] = xy;
    let yz = st(fadd(fmul(fmul(m, y), z), ld(t[1][2])));
    t[1][2] = yz;
    t[2][1] = yz;
    let zx = st(fadd(fmul(fmul(m, z), x), ld(t[2][0])));
    t[2][0] = zx;
    t[0][2] = zx;
}

/// `0x946940(d, m, I)`: the tensor carried by the mass `m` to the distance `d`: the diagonal more m·(the other two
/// squared), the products less m·(their two).
///
/// Every operation is an x87 one (`0x946940`..`0x9469DC`): the diagonal is ((a² + b²)·m) + t (`FADDP` `0x946954`,
/// `FMUL ST1` `0x946973`, `FADD [EAX+0x14]` `0x946975`, `FADD [EAX+0x28]` `0x94698A`, `FADDP ST2` `0x946960`), the products
/// t − ((x·m)·y) (`FSUBP` `0x94699A`), t − ((y·m)·z) (`0x9469B5`), t − ((m·z)·x) (`FSUBR` `0x9469CE`). [`fmul`], [`fadd`],
/// [`fsub`] keep the larger significand of two NaNs, as the exe does.
fn shift_from_center(d: [f32; 4], m: f32, t: &mut Mat34) {
    let (x, y, z, m) = (ld(d[0]), ld(d[1]), ld(d[2]), ld(m));
    t[0][0] = st(fadd(fmul(fadd(fmul(z, z), fmul(y, y)), m), ld(t[0][0])));
    t[1][1] = st(fadd(fmul(fadd(fmul(z, z), fmul(x, x)), m), ld(t[1][1])));
    t[2][2] = st(fadd(fmul(fadd(fmul(y, y), fmul(x, x)), m), ld(t[2][2])));
    let xy = st(fsub(ld(t[0][1]), fmul(fmul(x, m), y)));
    t[0][1] = xy;
    t[1][0] = xy;
    let yz = st(fsub(ld(t[1][2]), fmul(fmul(y, m), z)));
    t[1][2] = yz;
    t[2][1] = yz;
    let zx = st(fsub(ld(t[2][0]), fmul(fmul(m, z), x)));
    t[2][0] = zx;
    t[0][2] = zx;
}

/// `0x9465C0(r, m, &out)`: a solid sphere's properties; `None` (the exe returns 1 and writes nothing) for a mass or a
/// radius that is negative or 0 (`test ah, 0x41`: a NaN passes).
fn sphere(r: f32, m: f32) -> Option<MassProperties> {
    let refused = |x: f32| x <= 0.0;
    if refused(m) || refused(r) {
        return None;
    }
    let (rr, mm) = (ld(r), ld(m));
    // The products are x87 `FMUL`s: `FMUL ST2`, `FMUL ST1`, `FMUL [0xB579F0]` (`0x9465F7`..`0x9465FB`) for the inertia, and
    // `FMUL [0xB5AD10]`, `FMUL ST2`, `FMULP ST2` (`0x946651`..`0x946659`) for the volume (r·((r·4π/3)·r)).
    let i = st(fmul(fmul(fmul(rr, mm), rr), TWO_FIFTHS));
    let mut inertia = [[0.0f32; 4]; 3];
    for (k, row) in inertia.iter_mut().enumerate() {
        row[k] = i;
    }
    Some(MassProperties { volume: st(fmul(rr, fmul(fmul(rr, SPHERE_VOLUME), rr))), mass: m, com: [0.0; 4], inertia })
}

/// `0x88D400` then `0x88D070`: the rotation of `angle` about `axis` (its w lane included in the sine's product, as the
/// exe does): q = (sin(a/2)·axis, cos(a/2)), each lane stored, then the matrix of q.
fn axis_angle(axis: [f32; 4], angle: f32) -> Mat34 {
    let half = st(ld(angle) * HALF);
    let s = st(ld(half).sin());
    let q = [st(ld(axis[0]) * ld(s)), st(ld(axis[1]) * ld(s)), st(ld(axis[2]) * ld(s)), st(ld(half).cos())];
    let (x, y, z, w) = (ld(q[0]), ld(q[1]), ld(q[2]), ld(q[3]));
    let (x2, y2, z2) = (st(x + x), st(y + y), st(z + z));
    let (x2, y2, z2) = (ld(x2), ld(y2), ld(z2));
    let xx = ld(st(x * x2));
    let xy = ld(st(x * y2));
    let xz = ld(st(x * z2));
    let yy = ld(st(y * y2));
    let yz = ld(st(y * z2));
    let zz = ld(st(z * z2));
    let wx = ld(st(x2 * w));
    let wy = ld(st(y2 * w));
    let wz = ld(st(z2 * w));
    [
        [st(1.0 - (yy + zz)), st(xy + wz), st(xz - wy), 0.0],
        [st(xy - wz), st(1.0 - (xx + zz)), st(wx + yz), 0.0],
        [st(xz + wy), st(yz - wx), st(1.0 - (xx + yy)), 0.0],
    ]
}

/// `0x41F110`: acos with the ends: |x| ≥ 1 (`0x401750`, `fabs`) answers 0 for x > 0 and π otherwise.
fn acos_clamped(x: f32) -> f32 {
    if ld(x).abs() >= 1.0 {
        return if x > 0.0 { 0.0 } else { PI_F32 };
    }
    st(ld(x).acos())
}

/// `x` normalised as `0x949BB7`–`0x949C6F` / `0x949CD0`–`0x949D4B` do it: the squared length stored, its root stored,
/// the inverse of that stored (0 for a squared length of 0), each lane times it.
fn inverse_length(v: [f32; 3]) -> (f32, f32) {
    let (x, y, z) = (ld(v[0]), ld(v[1]), ld(v[2]));
    let len2 = st((x * x + y * y) + z * z);
    let inv = if len2 == 0.0 { 0.0 } else { st(1.0 / ld(st(fsqrt(len2)))) };
    (len2, inv)
}

/// The middle of the segment: each of the four lanes (a + b) stored, times ½ (`0x94A7A9`–`0x94A81F` in the cylinder).
fn midpoint(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let lane = |k: usize| st(ld(st(ld(a[k]) + ld(b[k]))) * HALF);
    [lane(0), lane(1), lane(2), lane(3)]
}

/// `0x949B80(a, b, r, m, &out)`: a capsule's properties. `None` for a mass or radius not above 0 (`0x949B8E`,
/// `0x949BA7`; a NaN passes, as `fcom` leaves C0 set). The axis is rotated onto z (unless its length is not above 0 or
/// it lies within [`NEAR_Z`] of z); the mass is shared between the cylinder and the hemispheres by their volumes; the
/// cylinder at the centre and a hemisphere at each end are combined ([`combine`]).
fn capsule(a: [f32; 4], b: [f32; 4], r: f32, m: f32) -> Option<MassProperties> {
    let above = |x: f32| x.is_nan() || 0.0 < x;
    if !above(m) || !above(r) {
        return None;
    }
    let d = [st(ld(b[0]) - ld(a[0])), st(ld(b[1]) - ld(a[1])), st(ld(b[2]) - ld(a[2]))];
    let (dx, dy, dz) = (ld(d[0]), ld(d[1]), ld(d[2]));
    let len2 = st((dx * dx + dy * dy) + dz * dz);
    let h = st(fsqrt(len2));
    let mut rotation = IDENTITY;
    if 0.0 < h {
        let (_, inv) = inverse_length(d);
        let n = [st(ld(inv) * dx), st(dy * ld(inv)), st(ld(inv) * dz)];
        let (nx, ny, nz) = (ld(n[0]), ld(n[1]), ld(n[2]));
        let dot = st((ny * 0.0 + nx * 0.0) + nz);
        if ld(st(ld(dot).abs())) < NEAR_Z {
            let axis = [st(nz * 0.0 - ny), st(nx - nz * 0.0), st(ny * 0.0 - nx * 0.0)];
            let (_, inv) = inverse_length(axis);
            let i = ld(inv);
            let axis = [st(i * ld(axis[0])), st(ld(axis[1]) * i), st(ld(axis[2]) * i), st(i * 0.0)];
            rotation = axis_angle(axis, acos_clamped(dot));
        }
    }
    let center = midpoint(a, b);
    let (rr, hh) = (ld(r), ld(h));
    let vs = st(((SPHERE_VOLUME * rr) * rr) * rr);
    let vc = st(((PI_FLOAT * rr) * rr) * hh);
    let total = ld(st(ld(vc) + ld(vs)));
    let ms = st((ld(vs) * ld(m)) / total);
    let mc = st((ld(vc) * ld(m)) / total);

    // The cylinder (`0x949EE2`–`0x94A03C`): Ixx = Iyy = h/2·h·½/3 + r²·¼, Izz = r²·½, times its mass.
    let half_h = hh * HALF;
    let r2 = rr * rr;
    let ixx = st(((half_h * hh) * HALF) / THREE + r2 * QUARTER);
    let mut inertia = [[0.0f32; 4]; 3];
    inertia[0][0] = ixx;
    inertia[1][1] = ixx;
    inertia[2][2] = st(HALF * r2);
    scale(&mut inertia, mc);
    let mut elements = vec![Element { mp: MassProperties { volume: vc, mass: mc, com: [0.0; 4], inertia }, rotation, translation: center }];

    // The hemispheres (`0x94A041`–`0x94A4DA`): at the centre ± R·(0, 0, h/2), each the sphere of mass ms halved about
    // its centre and moved to its own centre of mass (±3/8·r), with half the sphere's volume and mass.
    let hemi_volume = st(ld(vs) * HALF);
    let hemi_mass = st(ld(ms) * HALF);
    for (end, offset) in [(st(half_h), HEMISPHERE_UP), (st(-half_h), HEMISPHERE_DOWN)] {
        let v = rotate(&rotation, [0.0, 0.0, end, 0.0]);
        let translation = [st(ld(v[0]) + ld(center[0])), st(ld(v[1]) + ld(center[1])), st(ld(v[2]) + ld(center[2])), st(ld(v[3]) + ld(center[3]))];
        let com = [0.0, 0.0, st(offset * rr), 0.0];
        let mut inertia = sphere(r, ms).map_or([[0.0; 4]; 3], |s| s.inertia);
        scale(&mut inertia, HEMISPHERE_SHARE);
        shift_to_center(com, hemi_mass, &mut inertia);
        elements.push(Element { mp: MassProperties { volume: hemi_volume, mass: hemi_mass, com, inertia }, rotation, translation });
    }
    combine(&elements)
}

/// What `0x94A540` leaves: EAX = 1 and nothing written ([`Refused`](Self::Refused)); EAX = 0 with the combiner `0x947B60`
/// having refused, so `out` untouched ([`Uncombined`](Self::Uncombined)); or EAX = 0 with `out` written.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CylinderOutcome {
    Refused,
    Uncombined,
    Properties(MassProperties),
}

/// The axis `0xBF65C0` (0, 0, 1) that `0x94A540` and `0x949B80` turn the cylinder's axis onto.
const CYLINDER_AXIS: [f32; 3] = [0.0, 0.0, 1.0];

/// `0x94A540(a, b, r, m, &out)`: a cylinder's properties, the segment from `a` to `b` of length h with the radius `r` and the
/// mass `m`. Refused (EAX 1) for a mass or radius not above 0 (a NaN passes, as `fcom` leaves C0 set) and for an h not above 0
/// or a NaN. The axis is rotated onto z (`0xBF65C0`) unless it lies within [`NEAR_Z`] of it, where the rotation is the
/// identity (`0x94A76D`–`0x94A7A5`: the x87 stack's leftover 1.0 is what the three diagonal stores write); the one element (volume π·r²·h, Ixx = Iyy = h²/12 + r²/4 and Izz = r²/2 times
/// `m`, centre of mass 0, placed at the middle of the segment) goes through the combiner `0x947B60` (the element's
/// constructor `0x94BD90`: all zeros, an identity rotation). Its return is 0 whether or not the combiner refused.
pub fn cylinder(a: [f32; 4], b: [f32; 4], r: f32, m: f32) -> CylinderOutcome {
    let above = |x: f32| x.is_nan() || 0.0 < x;
    if !above(m) || !above(r) {
        return CylinderOutcome::Refused;
    }
    let d = [st(ld(b[0]) - ld(a[0])), st(ld(b[1]) - ld(a[1])), st(ld(b[2]) - ld(a[2]))];
    let (dx, dy, dz) = (ld(d[0]), ld(d[1]), ld(d[2]));
    let len2 = st((dy * dy + dx * dx) + dz * dz);
    let h = st(fsqrt(len2));
    if h.is_nan() || h <= 0.0 {
        return CylinderOutcome::Refused;
    }
    let (_, inv) = inverse_length(d);
    let n = [st(ld(inv) * dx), st(ld(inv) * dy), st(ld(inv) * dz)];
    let (nx, ny, nz) = (ld(n[0]), ld(n[1]), ld(n[2]));
    let g = CYLINDER_AXIS.map(ld);
    let dot = st((g[1] * ny + g[0] * nx) + g[2] * nz);
    let rotation = if ld(st(ld(dot).abs())) < NEAR_Z {
        // The axis g × n, normalised, and the rotation of acos(dot) about it (`0x94A699`–`0x94A76B`).
        let axis = [st(g[1] * nz - g[2] * ny), st(g[2] * nx - nz * g[0]), st(g[0] * ny - nx * g[1])];
        let (_, inv) = inverse_length(axis);
        let i = ld(inv);
        let axis = [st(i * ld(axis[0])), st(i * ld(axis[1])), st(i * ld(axis[2])), st(i * 0.0)];
        axis_angle(axis, acos_clamped(dot))
    } else {
        IDENTITY
    };
    let (rr, hh) = (ld(r), ld(h));
    let volume = st(((PI_FLOAT * rr) * rr) * hh);
    let half_h = hh * HALF;
    let r2 = rr * rr;
    let ixx = st(((half_h * hh) * HALF) / THREE + r2 * QUARTER);
    let mut inertia = [[0.0f32; 4]; 3];
    inertia[0][0] = ixx;
    inertia[1][1] = ixx;
    inertia[2][2] = st(HALF * r2);
    scale(&mut inertia, m);
    let element = Element { mp: MassProperties { volume, mass: m, com: [0.0; 4], inertia }, rotation, translation: midpoint(a, b) };
    match combine(&[element]) {
        Some(mp) => CylinderOutcome::Properties(mp),
        None => CylinderOutcome::Uncombined,
    }
}

/// `0x947B60(&elements, &out)`: the elements' total volume and mass, their centre of mass, and each tensor turned into
/// the common frame (`0x894770`) and carried to that centre (`0x946940`), summed (`0x8942B0`). `None` (the exe returns 1
/// and leaves `out`) when the total mass is not above 0 (`test ah, 0x41; jp`: a NaN passes).
fn combine(elements: &[Element]) -> Option<MassProperties> {
    let mut c = [0.0f32; 4];
    let (mut mass, mut volume) = (0.0f32, 0.0f32);
    for e in elements {
        let wc = transform_point(&e.rotation, e.translation, e.mp.com);
        let m = ld(e.mp.mass);
        for k in 0..4 {
            c[k] = st(ld(c[k]) + ld(wc[k]) * m);
        }
        mass = st(m + ld(mass));
        volume = st(ld(e.mp.volume) + ld(volume));
    }
    if mass <= 0.0 {
        return None;
    }
    let inv = ld(st(1.0 / ld(mass)));
    let com = [st(inv * ld(c[0])), st(ld(c[1]) * inv), st(ld(c[2]) * inv), st(inv * ld(c[3]))];
    let mut inertia = [[0.0f32; 4]; 3];
    for e in elements {
        let mut l = rotate_tensor(&e.mp.inertia, &e.rotation);
        let wc = transform_point(&e.rotation, e.translation, e.mp.com);
        let d = [st(ld(wc[0]) - ld(com[0])), st(ld(wc[1]) - ld(com[1])), st(ld(wc[2]) - ld(com[2])), st(ld(wc[3]) - ld(com[3]))];
        shift_from_center(d, e.mp.mass, &mut l);
        for (row, add) in inertia.iter_mut().zip(l.iter()) {
            for (v, a) in row.iter_mut().zip(add.iter()) {
                *v = st(ld(*a) + ld(*v));
            }
        }
    }
    Some(MassProperties { volume, mass, com, inertia })
}

/// qword `[0xB570B0]`: 1/3 as a float.
const THIRD: f64 = f64::from_bits(0x3FD5_5555_6000_0000);
/// qword `[0xB57F98]`: 0.1 as a float.
const TENTH: f64 = f64::from_bits(0x3FB9_9999_A000_0000);
/// qwords `[0xBEAB60]`, `[0xB57FD0]`, `[0xBEACF0]`.
const TWO: f64 = 2.0;
const FOUR: f64 = 4.0;
const EIGHT: f64 = 8.0;

/// Dwords by byte offset: a stack frame or an object of the exe's.
struct Dwords<const N: usize>([f32; N]);

impl<const N: usize> Index<usize> for Dwords<N> {
    type Output = f32;
    fn index(&self, o: usize) -> &f32 {
        &self.0[o / 4]
    }
}

impl<const N: usize> IndexMut<usize> for Dwords<N> {
    fn index_mut(&mut self, o: usize) -> &mut f32 {
        &mut self.0[o / 4]
    }
}

/// `this` of `0x947F50`: the axes A, B, C (`+0`, `+4`, `+8`), then the projection integrals `+0xC`..`+0x30`, the face
/// integrals `+0x34`..`+0x60` and the volume integrals T0, T1, T2, TP `+0x64`..`+0x88`.
struct Integrals {
    a: usize,
    b: usize,
    c: usize,
    s: Dwords<35>,
}

/// `0x946A00(points)` (ecx = the integrals): P1, Pa, Pb, Paa, Pab, Pbb, Paaa, Paab, Pabb, Pbbb of the triangle on the
/// A–B plane.
fn projection_integrals(o: &mut Integrals, p: &[[f32; 4]; 3]) {
    let (a, b) = (o.a, o.b);
    let s = &mut o.s;
    for k in (0xC..=0x30).step_by(4) {
        s[k] = 0.0;
    }
    let mut m = Dwords([0.0f32; 26]);
    let mut f = Fpu::new();
    f.fldq(THREE);
    for i in 0..3 {
        if i > 0 {
            f.fstp_st(0);
        }
        let j = (i + 1) % 3;
        m[0x60] = st(ld(p[i][a]));
        m[0x54] = st(ld(p[i][b]));
        m[0x64] = st(ld(p[j][a]));
        m[0x58] = st(ld(p[j][b]));
        f.fld(m[0x64]);
        f.fld_st(0);
        f.fld(m[0x60]);
        f.fld_st(0);
        f.fsubp(2);
        f.fxch(1);
        m[0x24] = f.fstp();
        f.fld(m[0x58]);
        f.fld_st(0);
        f.fld(m[0x54]);
        f.fld_st(0);
        f.fsubp(2);
        f.fxch(1);
        m[0x40] = f.fstp();
        f.fld_st(2);
        f.fmul_st(0);
        m[0x64] = f.fstp();
        f.fld(m[0x64]);
        f.fld_st(0);
        f.fmul_st(4);
        m[0x18] = f.fstp();
        f.fld_st(1);
        f.fmul_st(0);
        m[0x10] = f.fstp();
        f.fld(m[0x10]);
        f.fmul_st(2);
        m[0x1c] = f.fstp();
        f.fld_st(4);
        f.fmul_st(0);
        m[0x14] = f.fstp();
        f.fld_st(2);
        f.fmul_st(0);
        m[0x20] = f.fstp();
        f.fld(m[0x20]);
        f.fmul_st(3);
        m[0x44] = f.fstp();
        f.fld_st(4);
        f.fadd_st(4);
        m[0x2c] = f.fstp();
        f.fld(m[0x2c]);
        f.fmul_st(5);
        f.fadd_st(1);
        m[0x30] = f.fstp();
        f.fld(m[0x30]);
        f.fmul_st(5);
        f.fadd(m[0x18]);
        m[0x64] = f.fstp();
        f.fld_st(2);
        f.fadd_st(2);
        f.fmul_st(3);
        f.fadd(m[0x10]);
        m[0x34] = f.fstp();
        f.fld(m[0x34]);
        f.fmul_st(3);
        f.fadd(m[0x1c]);
        m[0x60] = f.fstp();
        f.fld_st(4);
        f.fadd_st(0);
        f.fmul_st(4);
        let q58 = f.g(0);
        f.fld(m[0x14]);
        f.fmul_st(7);
        f.faddp(1);
        f.fadd_st(1);
        m[0x38] = f.fstp();
        f.fld(m[0x14]);
        f.faddq(q58);
        f.fxch(1);
        f.fmulp(6);
        f.faddp(5);
        f.fxch(4);
        m[0x3c] = f.fstp();
        f.fld(m[0x2c]);
        f.fld(m[0x40]);
        f.fld_st(0);
        f.fmulp(2);
        f.fld(s[0xc]);
        f.faddp(2);
        f.fxch(1);
        m[0x2c] = f.fstp();
        s[0xc] = m[0x2c];
        f.fld(m[0x30]);
        f.fmul_st(1);
        f.fadd(s[0x10]);
        m[0x30] = f.fstp();
        s[0x10] = m[0x30];
        f.fld(m[0x64]);
        f.fld_st(0);
        f.fmul_st(2);
        f.fadd(s[0x18]);
        m[0x50] = f.fstp();
        s[0x18] = m[0x50];
        f.fld(m[0x18]);
        f.fmul_st(4);
        m[0x64] = f.fstp();
        f.fld_st(4);
        f.fmulp(1);
        f.fadd(m[0x64]);
        m[0x64] = f.fstp();
        f.fld(m[0x64]);
        f.fmul_st(1);
        f.fadd(s[0x24]);
        m[0x54] = f.fstp();
        s[0x24] = m[0x54];
        f.fld(m[0x34]);
        f.fld(m[0x24]);
        f.fld_st(0);
        f.fmulp(2);
        f.fld(s[0x14]);
        f.faddp(2);
        f.fxch(1);
        m[0x34] = f.fstp();
        s[0x14] = m[0x34];
        f.fld(m[0x60]);
        f.fld_st(0);
        f.fmulp(2);
        f.fld(s[0x20]);
        f.faddp(2);
        f.fxch(1);
        m[0x58] = f.fstp();
        s[0x20] = m[0x58];
        f.fld(m[0x1c]);
        f.fmul_st(6);
        m[0x64] = f.fstp();
        f.fld_st(2);
        f.fmulp(1);
        f.fadd(m[0x64]);
        m[0x64] = f.fstp();
        f.fld(m[0x64]);
        f.fmul(m[0x24]);
        f.fadd(s[0x30]);
        m[0x60] = f.fstp();
        s[0x30] = m[0x60];
        f.fld(m[0x38]);
        f.fmul_st(2);
        f.fld(m[0x3c]);
        f.fmul_st(6);
        f.faddp(1);
        f.fmulp(1);
        f.fadd(s[0x1c]);
        m[0x64] = f.fstp();
        s[0x1c] = m[0x64];
        f.fld(m[0x14]);
        f.fmul_st(3);
        m[0x14] = f.fstp();
        f.fld(m[0x14]);
        f.fldq(FOUR);
        f.fmul_to(1);
        f.fld(m[0x38]);
        f.fmul_st(4);
        f.faddp(2);
        f.fxch(1);
        m[0x38] = f.fstp();
        f.fld(m[0x38]);
        f.fmul_st(2);
        f.fld(m[0x3c]);
        f.fmul_st(5);
        f.fld(m[0x18]);
        f.fmul_st(3);
        f.faddp(1);
        m[0x3c] = f.fstp();
        f.fld(m[0x3c]);
        f.fmul_st(6);
        f.faddp(1);
        f.fmul(m[0x40]);
        f.fadd(s[0x28]);
        m[0x40] = f.fstp();
        s[0x28] = m[0x40];
        f.fld(m[0x20]);
        f.fldq(THREE);
        f.fmul_to(1);
        f.fld_st(6);
        f.fmulp(2);
        f.fld(m[0x44]);
        f.fmulp(3);
        f.fxch(1);
        f.faddp(2);
        f.fld_st(2);
        f.fadd_st(0);
        f.fmul(m[0x10]);
        f.faddp(2);
        f.fld(m[0x1c]);
        f.fld_st(0);
        f.faddp(3);
        f.fxch(2);
        m[0x3c] = f.fstp();
        f.fld(m[0x3c]);
        f.fmulp(5);
        f.fld(m[0x20]);
        f.fadd_st(0);
        f.fmulp(6);
        f.fld(m[0x44]);
        f.faddp(6);
        f.fmul_to(2);
        f.fld(m[0x10]);
        f.fmulp(3);
        f.fxch(5);
        f.faddp(2);
        f.fmulq(FOUR);
        f.faddp(1);
        m[0x44] = f.fstp();
        f.fmul(m[0x44]);
        f.faddp(1);
        f.fmul(m[0x24]);
        f.fadd(s[0x2c]);
        m[0x44] = f.fstp();
        f.fld(m[0x44]);
        s[0x2c] = f.fst();
    }
    f.fstp_st(1);
    // 0x946D3F: each sum by its divisor (qwords [0xBEA940] ×, [0xB11F48], [0xB5A228], [0xBEAA38], [0xB5AD30],
    // [0xB5AD28], [0xB5AD20], [0xBEB948], [0xBEB678], [0xB5AD18] ÷).
    s[0xc] = st(fmul(ld(s[0xc]), HALF));
    for (k, d) in [(0x10, 6.0), (0x18, 12.0), (0x24, 20.0), (0x14, -6.0), (0x20, -12.0), (0x30, -20.0), (0x1c, 24.0), (0x28, 60.0)] {
        s[k] = st(fdiv(ld(s[k]), d));
    }
    s[0x2c] = st(fdiv(f.pop(), -60.0));
}

/// `0x946DD0(points, &normal)` (ecx = the integrals): [`projection_integrals`], then Fa, Fb, Fc, Faa, Fbb, Fcc, Faaa,
/// Fbbb, Fccc, Faab, Fbbc, Fcca of the triangle.
fn face_integrals(o: &mut Integrals, p: &[[f32; 4]; 3], n: &[f32; 4]) {
    projection_integrals(o, p);
    let (na, nb, nc) = (n[o.a], n[o.b], n[o.c]);
    let s = &mut o.s;
    let mut g = Dwords([0.0f32; 15]);
    let mut f = Fpu::new();
    f.fld(n[0]);
    f.fchs();
    f.fmul(p[0][0]);
    f.fld(p[0][1]);
    f.fmul(n[1]);
    f.fsubp(1);
    f.fld(p[0][2]);
    f.fmul(n[2]);
    f.fsubp(1);
    g[0x38] = f.fstp();
    f.fld(nc);
    f.fld1();
    f.fdivrp(1);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fld_st(0);
    f.fmul_st(0);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fld_st(0);
    f.fmul_st(2);
    g[0x4] = f.fstp();
    f.fld(s[0x10]);
    f.fmul_st(2);
    s[0x34] = f.fstp();
    f.fld(s[0x14]);
    f.fmul_st(2);
    s[0x38] = f.fstp();
    f.fld(s[0xc]);
    f.fld(g[0x38]);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(2);
    f.fchs();
    g[0x8] = f.fstp();
    f.fld(nb);
    f.fmul(s[0x14]);
    f.fld(na);
    f.fmul(s[0x10]);
    f.faddp(1);
    f.fadd_st(1);
    f.fmul(g[0x8]);
    s[0x3c] = f.fstp();
    f.fld(s[0x18]);
    f.fmul_st(3);
    s[0x40] = f.fstp();
    f.fld(s[0x20]);
    f.fmul_st(3);
    s[0x44] = f.fstp();
    g[0x34] = st(ld(na));
    g[0x38] = st(ld(nb));
    f.fld(g[0x34]);
    f.fld(g[0x38]);
    f.fld(na);
    f.fldq(TWO);
    f.fmul_to(1);
    f.fld(nb);
    f.fmulp(2);
    f.fld(s[0x1c]);
    f.fmulp(2);
    f.fld_st(3);
    f.fmulp(4);
    f.fxch(3);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fmul(s[0x18]);
    f.faddp(1);
    f.fld_st(1);
    f.fmulp(2);
    f.fxch(1);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fmul(s[0x20]);
    f.faddp(1);
    f.fld(nb);
    f.fmul(s[0x14]);
    f.fld(na);
    f.fmul(s[0x10]);
    f.faddp(1);
    f.fmul_st(2);
    f.fadd_st(3);
    f.fmul_st(4);
    f.faddp(1);
    f.fmul(g[0x4]);
    s[0x48] = f.fstp();
    f.fld_st(3);
    f.fmul(s[0x24]);
    s[0x4c] = f.fstp();
    f.fld_st(3);
    f.fmul(s[0x30]);
    s[0x50] = f.fstp();
    g[0x34] = st(ld(na));
    g[0xc] = st(ld(na));
    g[0x14] = st(ld(nb));
    g[0x38] = st(ld(nb));
    g[0x1c] = st(ld(na));
    g[0x24] = st(ld(nb));
    f.fld(g[0xc]);
    f.fld(g[0x34]);
    f.fld(g[0x14]);
    f.fld(g[0x38]);
    let q14 = f.pop();
    f.fld(g[0x1c]);
    let q1c = f.pop();
    f.fld(g[0x24]);
    let qc = f.pop();
    f.fxch(5);
    let q28 = f.g(0);
    f.fld_st(2);
    f.fmulp(3);
    f.fxch(2);
    g[0x24] = f.fstp();
    f.fld(g[0x24]);
    f.fmulq(THREE);
    f.fmul(nb);
    f.fmul(s[0x28]);
    f.fld_st(1);
    f.fmulp(2);
    f.fld(g[0x34]);
    f.fmulp(2);
    f.fxch(1);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fmul(s[0x24]);
    f.faddp(1);
    f.fld_st(4);
    f.fmulp(5);
    f.fxch(4);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fld(na);
    f.fmulq(THREE);
    f.fmulp(1);
    f.fmul(s[0x2c]);
    f.faddp(4);
    f.fldq(q14);
    f.fmul_st(0);
    f.fmul(g[0x38]);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fmul(s[0x30]);
    f.faddp(4);
    f.fld(na);
    f.fmul_st(2);
    f.fmul(nb);
    f.fmul(s[0x1c]);
    f.fldq(q1c);
    f.fmul_st(0);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fmul(s[0x18]);
    f.faddp(1);
    f.fldq(qc);
    f.fmul_st(0);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fmul(s[0x20]);
    f.faddp(1);
    f.fld_st(1);
    f.fmulq(THREE);
    f.fmulp(1);
    f.faddp(4);
    f.fld(nb);
    f.fmul(s[0x14]);
    f.fld(na);
    f.fmul(s[0x10]);
    f.faddp(1);
    f.fmulq(THREE);
    f.faddp(3);
    f.fldq(q28);
    f.fmul_st(0);
    f.fmulp(3);
    f.fxch(3);
    f.faddp(2);
    f.fld(g[0x4]);
    f.fld_st(0);
    f.fmul_st(5);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fchs();
    f.fmulp(3);
    f.fxch(2);
    s[0x54] = f.fstp();
    f.fld(s[0x28]);
    f.fmulp(4);
    f.fxch(3);
    s[0x58] = f.fstp();
    f.fld(nb);
    f.fmul(s[0x30]);
    f.fld(na);
    f.fmul(s[0x2c]);
    f.faddp(1);
    f.fld(s[0x20]);
    f.fmul_st(3);
    f.faddp(1);
    f.fmul(g[0x8]);
    s[0x5c] = f.fstp();
    g[0x34] = st(ld(na));
    g[0x38] = st(ld(nb));
    f.fld(g[0x34]);
    f.fld(g[0x38]);
    f.fld(na);
    f.fmul_st(5);
    f.fmul(nb);
    f.fmul(s[0x28]);
    f.fld_st(2);
    f.fmulp(3);
    f.fxch(2);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fmul(s[0x24]);
    f.faddp(2);
    f.fmul_st(0);
    g[0x34] = f.fstp();
    f.fld(g[0x34]);
    f.fmul(s[0x2c]);
    f.faddp(1);
    f.fld(na);
    f.fmul(s[0x18]);
    f.fld(s[0x1c]);
    f.fmul(nb);
    f.faddp(1);
    f.fmulp(4);
    f.fld(s[0x10]);
    f.fmul_st(3);
    f.faddp(4);
    f.fxch(3);
    f.fmulp(2);
    f.fxch(2);
    f.faddp(1);
    f.fmulp(1);
    s[0x60] = f.fstp();
}

/// `0x947F50(&geometry, &shift)` (ecx = the integrals): the volume integrals of the geometry's triangles, each vertex
/// moved by `shift`. A triangle whose normal's length is not above 0 adds nothing (`0x94811C`).
fn volume_integrals(g: &ConvexGeometry, shift: [f32; 4]) -> Integrals {
    let mut o = Integrals { a: 0, b: 0, c: 0, s: Dwords([0.0; 35]) };
    let x = |a: f32, b: f32| fmul(ld(a), ld(b));
    for t in &g.triangles {
        let p = t.map(|i| {
            let v = g.vertices[i as usize];
            [0, 1, 2, 3].map(|k| st(fadd(ld(v[k]), ld(shift[k]))))
        });
        let e1 = [0, 1, 2].map(|k| st(fsub(ld(p[1][k]), ld(p[0][k]))));
        let e2 = [0, 1, 2].map(|k| st(fsub(ld(p[2][k]), ld(p[0][k]))));
        let n = [st(fsub(x(e1[1], e2[2]), x(e2[1], e1[2]))), st(fsub(x(e1[2], e2[0]), x(e2[2], e1[0]))), st(fsub(x(e1[0], e2[1]), x(e2[0], e1[1])))];
        let len = st(fsqrt(st(fadd(fadd(x(n[0], n[0]), x(n[1], n[1])), x(n[2], n[2])))));
        if len <= 0.0 || len.is_nan() {
            continue;
        }
        let inv = ld(st(fdiv(1.0, ld(len))));
        let n = [st(fmul(ld(n[0]), inv)), st(fmul(ld(n[1]), inv)), st(fmul(ld(n[2]), inv)), st(fmul(inv, 0.0))];
        // 0x94815C: C is the axis of the largest |n|, A and B the next two.
        let m = [n[0].abs(), n[1].abs(), n[2].abs()];
        o.c = if m[1] < m[0] && m[2] < m[0] {
            0
        } else if m[1] > m[2] {
            1
        } else {
            2
        };
        o.a = (o.c + 1) % 3;
        o.b = (o.a + 1) % 3;
        face_integrals(&mut o, &p, &n);
        let axes = [o.a, o.b, o.c];
        let s = &mut o.s;
        let f0 = match axes {
            [0, ..] => s[0x34],
            [_, 0, _] => s[0x38],
            _ => s[0x3c],
        };
        s[0x64] = st(fadd(x(n[0], f0), ld(s[0x64])));
        for (t, face) in [(0x68, 0x40), (0x74, 0x4c), (0x80, 0x58)] {
            for (k, axis) in axes.into_iter().enumerate() {
                let at = t + 4 * axis;
                s[at] = st(fadd(x(n[axis], s[face + 4 * k]), ld(s[at])));
            }
        }
    }
    let s = &mut o.s;
    for k in 0..3 {
        s[0x68 + 4 * k] = st(fmul(ld(s[0x68 + 4 * k]), HALF));
        s[0x74 + 4 * k] = st(fdiv(ld(s[0x74 + 4 * k]), THREE));
        s[0x80 + 4 * k] = st(fmul(ld(s[0x80 + 4 * k]), HALF));
    }
    o
}

/// `0x9470B0(mass, density, &com, &inertia)` (ecx = the integrals): the centre of mass T1/T0, and the tensor from T2
/// and TP times the density, moved to that centre ([`shift_to_center`]).
fn finish(o: &Integrals, mass: f32, density: f32, com: &mut [f32; 4], t: &mut Mat34) {
    let s = &o.s;
    for k in 0..3 {
        com[k] = st(fdiv(ld(s[0x68 + 4 * k]), ld(s[0x64])));
    }
    let d = ld(density);
    t[0][0] = st(fmul(fadd(ld(s[0x7c]), ld(s[0x78])), d));
    t[1][1] = st(fmul(fadd(ld(s[0x7c]), ld(s[0x74])), d));
    t[2][2] = st(fmul(fadd(ld(s[0x78]), ld(s[0x74])), d));
    let nd = ld(st(-d));
    for (k, (i, j)) in [(0, 1), (1, 2), (2, 0)].into_iter().enumerate() {
        let v = st(fmul(ld(s[0x80 + 4 * k]), nd));
        t[i][j] = v;
        t[j][i] = v;
    }
    shift_to_center(*com, mass, t);
}

/// `0x9471F0(vertices, n, &center, &extent)`: the box of the vertices (four lanes): centre min·½ + max·½, extent
/// max − min; zeros for no vertices.
fn aabb(v: &[[f32; 4]]) -> ([f32; 4], [f32; 4]) {
    if v.is_empty() {
        return ([0.0; 4], [0.0; 4]);
    }
    let mut lo = [f32::from_bits(0x7F7F_FFEE); 4];
    let mut hi = [f32::from_bits(0xFF7F_FFEE); 4];
    for p in v {
        for k in 0..4 {
            if lo[k] > p[k] {
                lo[k] = p[k];
            }
            if hi[k] < p[k] {
                hi[k] = p[k];
            }
        }
    }
    let center = [0, 1, 2, 3].map(|k| st(fadd(fmul(ld(lo[k]), HALF), fmul(ld(hi[k]), HALF))));
    let extent = [0, 1, 2, 3].map(|k| st(fsub(ld(hi[k]), ld(lo[k]))));
    (center, extent)
}

/// `0x946670(&halfExtents, mass, &out)`: a box's properties, volume 8·x·y·z and Ixx = m/3·(y² + z²) etc.; `None` (the
/// exe returns 1, writing nothing) for a mass below or equal to 0.
fn box_properties(h: [f32; 4], m: f32) -> Option<MassProperties> {
    if m <= 0.0 {
        return None;
    }
    let k = ld(st(fmul(THIRD, ld(m))));
    let sq = [0, 1, 2].map(|i| fmul(ld(h[i]), ld(h[i])));
    let mut inertia = [[0.0f32; 4]; 3];
    inertia[0][0] = st(fmul(fadd(sq[1], sq[2]), k));
    inertia[1][1] = st(fmul(fadd(sq[2], sq[0]), k));
    inertia[2][2] = st(fmul(fadd(sq[1], sq[0]), k));
    let volume = st(fmul(fmul(fmul(ld(h[1]), ld(h[0])), ld(h[2])), EIGHT));
    Some(MassProperties { volume, mass: m, com: [0.0; 4], inertia })
}

/// `0x948370(&geometry, mass, &out)`: the hull's properties by its triangles' integrals about its box's centre; its
/// box's (passed the box's extent as half extents) when the hull's volume is not above 0. A diagonal below a tenth of the
/// box's is raised to it, with the centre of mass on that axis the box's and the products on it raised to 0
/// (`0x948507`). The exe adds the box's centre to the words of the output at `+0x10..+0x1C` (the fourth lane too) and
/// writes the lane at `+0x1C` nowhere else: the output starts zeroed, as the mass properties constructor `0x41BD70` leaves
/// it.
fn hull_properties(g: &ConvexGeometry, mass: f32) -> MassProperties {
    let mass = if 0.0 < mass || mass.is_nan() { mass } else { 1.0 };
    let (center, extent) = aabb(&g.vertices);
    let mut boxed = box_properties(extent, mass).unwrap_or_default();
    boxed.com = center;
    let o = volume_integrals(g, center.map(|c| -c));
    let volume = o.s[0x64];
    if volume <= 0.0 {
        return boxed;
    }
    let mut out = MassProperties { volume, mass, ..MassProperties::default() };
    let density = st(fdiv(ld(mass), ld(volume)));
    finish(&o, mass, density, &mut out.com, &mut out.inertia);
    out.com = [0, 1, 2, 3].map(|k| st(fadd(ld(out.com[k]), ld(center[k]))));
    for (i, &c) in center.iter().enumerate().take(3) {
        let floor = fmul(ld(boxed.inertia[i][i]), TENTH);
        if ld(out.inertia[i][i]) < floor {
            out.inertia[i][i] = st(floor);
            out.com[i] = c;
            for j in (0..3).filter(|&j| j != i) {
                let v = if out.inertia[i][j] < 0.0 { 0.0 } else { out.inertia[i][j] };
                out.inertia[i][j] = v;
                out.inertia[j][i] = v;
            }
        }
    }
    out
}

/// `0x948870(points, 0x10, n, mass, &out)` (the part after its refusal is the block Ghidra lists as `0x948889`): the
/// properties of the hull of `points` (createConvexGeometry `0x906AD0`,
/// then [`hull_properties`]) with the mass `mass`; `None` for a mass not above 0. The copy it makes (`0x9488F1`) takes
/// x, y and z; its w is not written (0 here).
fn convex_vertices(points: &[[f32; 4]], mass: f32) -> Result<Option<MassProperties>, String> {
    if !(0.0 < mass || mass.is_nan()) {
        return Ok(None);
    }
    let copy: Vec<[f32; 4]> = points.iter().map(|p| [p[0], p[1], p[2], 0.0]).collect();
    let mut mp = hull_properties(&convex_geometry(&copy)?, mass);
    mp.mass = mass;
    Ok(Some(mp))
}

/// f32 `[0xB59D30]` (1e-5): the radius below it makes the triangle flat, a normal shorter than it a point.
const TRIANGLE_EPSILON: f32 = f32::from_bits(0x3727_C5AC);
/// qword `[0xBEB838]` (9.0): the factor of the centroid's own square in the flat triangle's sums.
const NINE: f64 = 9.0;
/// qword `[0xB5A228]` (12.0): the mass is shared into twelfths in the flat triangle's sums.
const TWELVE: f64 = 12.0;
/// The prism's triangles `0x949860`..`0x949A92`: vertices 0, 2, 4 are the three corners lifted along the normal and 1, 3,
/// 5 the same corners lowered.
const PRISM_TRIANGLES: [[u32; 3]; 8] = [[0, 2, 4], [1, 5, 3], [0, 3, 2], [0, 1, 3], [1, 0, 4], [1, 4, 5], [2, 5, 4], [2, 3, 5]];

/// `0x948EB0(a, b, c, mass, radius, &out)`: the mass properties of the triangle `a`, `b`, `c` as a surface of `radius`.
/// `None` (the exe returns 1 and writes nothing) for a mass not above 0 or a radius below 0 (a NaN passes, as `fcom`
/// leaves C0 set). The normal is (c − b) × (a − b), each lane stored, and its length L the root of the stored squared
/// length (`0x948F2D`–`0x948FAF`). The centre of mass is a third of the corners' sum (each partial sum stored,
/// `0x948FCD`–`0x949068`). A radius below [`TRIANGLE_EPSILON`] gives the flat triangle (`0x948FC9`–`0x949221`): the
/// tensor of the three corners and the centroid in twelfths of the mass, shifted to the centre by [`shift_to_center`]
/// (`0x946890`). A radius not below it and L below it gives a point of the whole mass at the centroid
/// (`0x949239`–`0x94938E`). Otherwise the unit normal (`1 / L`, `0x9493D2`–`0x94944C`) lifts and lowers each corner by
/// half the radius into the six vertices of a prism (`0x94944C`–`0x949689`), whose eight triangles
/// ([`PRISM_TRIANGLES`]) go through [`hull_properties`] (`0x948370`; its volume array and the geometry's arrays are not
/// ported). The result is mass at `+4`, the centre at `+0x10`, the tensor at `+0x20` and L·½·radius at `+0`.
///
/// A squared length of 0 gives L = 0, which the point arm takes: the prism's test for it (`0x9493A3`) never answers 0 here.
///
/// The flat and the point arms leave the tensor's fourth lanes (`+0x2C`, `+0x3C`, `+0x4C`) as the stack held them; they
/// are 0 here.
pub fn triangle_surface(a: [f32; 4], b: [f32; 4], c: [f32; 4], mass: f32, radius: f32) -> Option<MassProperties> {
    if !(mass.is_nan() || 0.0 < mass) || radius < 0.0 {
        return None;
    }
    let (v1, v0) = ([0, 1, 2].map(|k| st(fsub(ld(c[k]), ld(b[k])))), [0, 1, 2].map(|k| st(fsub(ld(a[k]), ld(b[k])))));
    let product = |p: f32, q: f32, r: f32, s: f32| st(fsub(fmul(ld(p), ld(q)), fmul(ld(r), ld(s))));
    let n = [product(v0[2], v1[1], v0[1], v1[2]), product(v1[2], v0[0], v0[2], v1[0]), product(v1[0], v0[1], v0[0], v1[1])];
    let sq = |x: f32| fmul(ld(x), ld(x));
    let len2 = st(fadd(fadd(sq(n[1]), sq(n[0])), sq(n[2])));
    let length = st(fsqrt(len2));
    let (flat, point) = (radius < TRIANGLE_EPSILON, length < TRIANGLE_EPSILON);
    let (center, inertia) = if flat || point {
        let center = [0, 1, 2, 3].map(|k| {
            let ab = st(fadd(ld(b[k]), ld(a[k])));
            st(fmul(THIRD, ld(st(fadd(ld(c[k]), ld(ab))))))
        });
        let g = center.map(ld);
        let mut t: Mat34 = [[0.0; 4]; 3];
        if flat {
            let md = fdiv(ld(mass), TWELVE);
            let kg = [fmul(g[0], NINE), fmul(g[1], NINE), fmul(g[2], NINE)];
            let diag = |k: usize| {
                let own = fadd(sq(a[k]), fmul(g[k], kg[k]));
                st(fmul(fadd(sq(c[k]), fadd(sq(b[k]), own)), md))
            };
            let (txx, tyy, tzz) = (diag(0), diag(1), diag(2));
            t[0][0] = st(fadd(ld(tzz), ld(tyy)));
            t[1][1] = st(fadd(ld(tzz), ld(txx)));
            t[2][2] = st(fadd(ld(txx), ld(tyy)));
            let cross = |i: usize, j: usize, own: f64| {
                let p = fadd(fadd(fadd(fmul(ld(a[i]), ld(a[j])), own), fmul(ld(b[i]), ld(b[j]))), fmul(ld(c[i]), ld(c[j])));
                st(-ld(st(fmul(p, md))))
            };
            let xy = cross(1, 0, fmul(g[1], kg[0]));
            let xz = cross(0, 2, fmul(kg[0], g[2]));
            let yz = cross(1, 2, fmul(kg[1], g[2]));
            (t[0][1], t[1][0], t[0][2], t[2][0], t[1][2], t[2][1]) = (xy, xy, xz, xz, yz, yz);
            shift_to_center(center, mass, &mut t);
        } else {
            let m = ld(mass);
            let (gx2, gy2, gz2) = (fmul(g[0], g[0]), fmul(g[1], g[1]), fmul(g[2], g[2]));
            t[0][0] = st(fmul(fadd(gy2, gz2), m));
            t[1][1] = st(fmul(fadd(gz2, gx2), m));
            t[2][2] = st(fmul(fadd(gy2, gx2), m));
            let off = |p: f64, q: f64| st(fmul(fmul(p, q), -m));
            let (xy, xz, yz) = (off(g[1], g[0]), off(g[0], g[2]), off(g[1], g[2]));
            (t[0][1], t[1][0], t[0][2], t[2][0], t[1][2], t[2][1]) = (xy, xy, xz, xz, yz, yz);
        }
        (center, t)
    } else {
        let inv = st(fdiv(1.0, ld(length)));
        let unit = [st(fmul(ld(inv), ld(n[0]))), st(fmul(ld(n[1]), ld(inv))), st(fmul(ld(n[2]), ld(inv))), st(fmul(ld(inv), 0.0))];
        let up = st(fmul(HALF, ld(radius)));
        let down = st(fmul(-ld(radius), HALF));
        let lift = |p: [f32; 4], h: f32| [0, 1, 2, 3].map(|k| st(fadd(fmul(ld(h), ld(unit[k])), ld(p[k]))));
        let vertices = vec![lift(a, up), lift(a, down), lift(b, up), lift(b, down), lift(c, up), lift(c, down)];
        let geometry = ConvexGeometry { vertices, triangles: PRISM_TRIANGLES.to_vec(), planes: Vec::new() };
        let mp = hull_properties(&geometry, mass);
        (mp.com, mp.inertia)
    };
    Some(MassProperties { volume: st(fmul(fmul(ld(length), HALF), ld(radius))), mass: st(ld(mass)), com: center, inertia })
}

/// getCollisionSpheres `0x8BAD00` of an `hkpConvexVerticesShape`: each vertex with w = the radius.
fn collision_spheres(s: &ConvexVerticesShape) -> Vec<[f32; 4]> {
    (0..s.num_vertices.max(0) as usize)
        .map(|i| {
            let b = &s.rotated_vertices[i / 4];
            [b[0][i % 4], b[1][i % 4], b[2][i % 4], s.radius]
        })
        .collect()
}

/// The shapes [`shape_mass_properties`] takes: the dispatcher's arm is chosen by the shape's type `+0xC` (byte table
/// `0x94B6C0`, jumps `0x94B688`).
pub enum MassShape<'a> {
    /// Type 2, the arm `0x94B02F`: [`sphere`] of its radius `+0x10` at mass 1.
    Sphere(&'a SphereShape),
    /// Type 6, the arm `0x94B4AC`.
    Capsule(&'a CapsuleShape),
    /// Type 7, the arm `0x94B093`.
    ConvexVertices(&'a ConvexVerticesShape),
    /// Any other type, by its type byte: its arm is not ported.
    Other(u8),
}

/// `0x94BAF0(shape, mass, &out)`: the properties of `shape` at density 1 (`0x94AF80` with the identity transform: the
/// arm's properties at mass 1, times their volume, `0x9469E0`, combined with the zero accumulator, `0x947B60`), then
/// scaled to `mass` (`mass / volume`, `0x94BBD9`). A volume of 0 leaves the output zero (`0x94B511`, `0x94BBD7`).
pub fn shape_mass_properties(shape: MassShape<'_>, mass: f32) -> Result<MassProperties, String> {
    let mp = match shape {
        MassShape::Sphere(s) => sphere(s.radius, 1.0).unwrap_or_default(),
        MassShape::Capsule(c) => capsule(c.vertex_a, c.vertex_b, c.radius, 1.0).unwrap_or_default(),
        MassShape::ConvexVertices(s) => convex_vertices(&collision_spheres(s), 1.0)?.unwrap_or_default(),
        MassShape::Other(t) => return Err(format!("0x94AF80: the mass properties of shape type {t} (its arm of the jump table 0x94B688) are not ported; the sphere's (type 2), the capsule's (type 6) and the convex vertices' (type 7) are")),
    };
    if mp.volume == 0.0 {
        return Ok(MassProperties::default());
    }
    let mut mp = mp;
    let volume = mp.volume;
    scale_properties(&mut mp, volume);
    let zero = Element::new();
    let shaped = Element { mp, rotation: IDENTITY, translation: [0.0; 4] };
    let Some(mut acc) = combine(&[zero, shaped]) else { return Ok(MassProperties::default()) };
    if acc.volume == 0.0 {
        return Ok(acc);
    }
    let density = st(ld(mass) / ld(acc.volume));
    scale_properties(&mut acc, density);
    Ok(acc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hkp::motion::{Motion, MOTION_SPHERE_INERTIA};

    /// The winch's segment capsule as both captures hold it (`0x1ED87F80` in the copter drop's
    /// `copter_winch_dump/1218_213453` 6000 ms dump): radius 0.03, vertices (0, ±0.09, 0) with w = the radius.
    fn segment() -> CapsuleShape {
        let r = f32::from_bits(0x3CF5_C28F);
        let y = f32::from_bits(0x3DB8_51EB);
        CapsuleShape { radius: r, vertex_a: [0.0, y, 0.0, r], vertex_b: [0.0, -y, 0.0, r] }
    }

    /// The inverse inertia a sphere motion keeps for the properties (setInertiaLocal `0x8F5630` on the diagonal).
    fn sphere_inverse(mp: &MassProperties) -> u32 {
        let mut m = Motion { motion_type: MOTION_SPHERE_INERTIA, ..Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0, 0, 2) };
        m.set_inertia_local([mp.inertia[0][0], mp.inertia[1][1], mp.inertia[2][2]]);
        m.inertia_and_mass_inv[0].to_bits()
    }

    /// The cable's build `0x443D9D` (2500 kg, `[0xBEAB3C]`, no cargo) and its rebuild `0x444458` with the copter drop's
    /// 150 kg cargo (min(3.5·150, 20000) + 2500 = 3025): the segments' inverse inertia lanes are the captures' words,
    /// 0x3DBE8825 in the flying-winch dump (`0x1E2F0B90`) and 0x3D9D76DD in the copter drop's (`0x1EF11790`).
    #[test]
    fn the_segment_capsules_inertia_is_the_captures() {
        let c = segment();
        for (mass, want) in [(2500.0f32, 0x3DBE_8825u32), (3025.0, 0x3D9D_76DD)] {
            let mp = shape_mass_properties(MassShape::Capsule(&c), mass).unwrap();
            assert_eq!(sphere_inverse(&mp), want, "mass {mass}: {mp:?}");
        }
    }

    /// The hook's hkpConvexVerticesShape in the copter drop's 6000 ms dump (`0x1FD9D350`): radius 0.05, 24 vertices in
    /// six blocks at `0x1FD9D3B0`.
    fn hook() -> ConvexVerticesShape {
        const BLOCKS: [[[u32; 4]; 3]; 6] = [
            [[0xBE4E336E, 0xBE37BB28, 0xBE11CE56, 0xBE11CE55], [0xBD845F2C, 0xBDEEED05, 0xBD845F1E, 0xBD845F1F], [0x33175342, 0x32E62803, 0xBE11CE51, 0x3E11CE55]],
            [[0xBE01EADC, 0xBE01EADC, 0xBDADFEEF, 0xBD761178], [0xBDEEED04, 0xBDEEED04, 0x3E30E2BF, 0x3E30E2C0], [0xBE01EAD7, 0x3E01EADC, 0x33186814, 0x3D761088]],
            [[0xBD761176, 0xB5DB99AB, 0xB5D56D43, 0xB42D8D14], [0x3E30E2BF, 0xBD845E6A, 0xBD845F2B, 0xBDEEED04], [0xBD76107B, 0x3E4E336A, 0xBE4E3399, 0x3E37BB25]],
            [[0xB34E7B1C, 0xB2039048, 0x32C4A8D4, 0x3D761084], [0x3E30E2BF, 0xBDEEED04, 0x3E30E2BD, 0x3E30E2BF], [0x3DADFEEE, 0xBE37BB25, 0xBDADFEEB, 0x3D76116D]],
            [[0x3D761088, 0x3DADFEEE, 0x3E01EADB, 0x3E01EADE], [0x3E30E2BF, 0x3E30E2BE, 0xBDEEED04, 0xBDEEED03], [0xBD76116F, 0xB2B1F272, 0xBE01EADB, 0x3E01EAD6]],
            [[0x3E11CE54, 0x3E11CE59, 0x3E37BB23, 0x3E4E3395], [0xBD845F36, 0xBD845F2F, 0xBDEEED04, 0xBD845E66], [0xBE11CE53, 0x3E11CE4E, 0x31A78427, 0xB2058BD1]],
        ];
        ConvexVerticesShape {
            radius: f32::from_bits(0x3D4C_CCCD),
            aabb_half_extents: [0.0; 4],
            aabb_center: [0.0; 4],
            rotated_vertices: BLOCKS.iter().map(|b| b.map(|r| r.map(f32::from_bits))).collect(),
            num_vertices: 24,
            plane_equations: Vec::new(),
        }
    }

    /// The cable's build `0x4436B0` takes the hook's properties at 102400 kg (`[0xBEB70C]`): its sphere motion's inverse
    /// inertia is the copter drop's 0x3A452C6B (`0x1EF15990`).
    #[test]
    fn the_hooks_inertia_is_the_captures() {
        let mp = shape_mass_properties(MassShape::ConvexVertices(&hook()), 102400.0).unwrap();
        assert_eq!(sphere_inverse(&mp), 0x3A45_2C6B, "{mp:?}");
    }

    /// Another shape type is named, not answered.
    #[test]
    fn another_arm_is_named() {
        let e = shape_mass_properties(MassShape::Other(5), 320.0).unwrap_err();
        assert!(e.contains("0x94AF80") && e.contains("type 5"), "{e}");
    }

    /// The sphere arm `0x94B02F` (`0x9465C0` at mass 1, then the tail's scale to the mass): 2/5·m·r² on the diagonal,
    /// the centre of mass at the origin; the no-model winch hook's sphere (radius 0.3) at 102400 kg (`0x443D2E`).
    #[test]
    fn the_sphere_arm_gives_two_fifths_m_r_squared() {
        let s = SphereShape { radius: 0.3 };
        let mp = shape_mass_properties(MassShape::Sphere(&s), 102_400.0).unwrap();
        let want = 0.4f64 * 102_400.0 * 0.09;
        for k in 0..3 {
            assert!((f64::from(mp.inertia[k][k]) - want).abs() < want * 1e-6, "{mp:?}");
        }
        assert_eq!(mp.com, [0.0; 4]);
        assert_eq!(mp.mass, 102_400.0);
    }
}

/// The exe's own bytes (`tests/fn_vectors/<va>.vec`, run by `mercs2_probe fn-vectors`) against the private items above:
/// each returned case's inputs go to the port's item, and every captured output is compared bit for bit.
#[cfg(test)]
mod fn_vectors {
    use super::{
        aabb, box_properties, collision_spheres, convex_vertices, finish, rotate_tensor, scale, scale_properties, shift_from_center,
        shift_to_center, sphere, Dwords, Integrals, Mat34, MassProperties,
    };
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The little-endian f32 at byte `off`.
    fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]))
    }

    /// A 3x4 matrix from its 48 bytes (rows of four floats, row `r` at `16·r`).
    fn mat_from(b: &[u8]) -> Mat34 {
        let mut m = [[0.0f32; 4]; 3];
        for (r, row) in m.iter_mut().enumerate() {
            for (k, v) in row.iter_mut().enumerate() {
                *v = f32_at(b, 16 * r + 4 * k);
            }
        }
        m
    }

    /// The 48 bytes of a matrix, bit for bit.
    fn mat_bytes(m: &Mat34) -> Vec<u8> {
        m.iter().flatten().flat_map(|x| x.to_le_bytes()).collect()
    }

    /// The little-endian words of a byte buffer.
    fn words(b: &[u8]) -> Vec<u32> {
        b.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()
    }

    /// A signalling single: exponent all ones, fraction not zero, top fraction bit clear.
    fn is_snan(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 && (w & 0x0040_0000) == 0
    }

    /// The NaN an invalid operation gives (0 times an infinity, infinity minus infinity, 0/0): `0xFFC00000` on the exe's
    /// x86 and `0x7FC00000` on this arm64 machine for the same Rust (brief, "The NaN an invalid operation gives"). Only
    /// that exact pair is taken as equal, and only where the exe wrote it.
    fn invalid_operation_pair(exe: u32, port: u32) -> bool {
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    /// Compare a port result with the exe's captured bytes, bit for bit. The signalling-NaN rule (main's note on this
    /// lane, 2026-12-21): the harness keeps a signalling NaN's bits through `fld m32`, and a real x87 quiets it at the
    /// load, as the port's `ld` does. On a row whose float inputs include a signalling NaN, the top fraction bit of every
    /// NaN float at `float_offsets` is set on both sides before the comparison; on every other row nothing is changed.
    fn compare(port: &[u8], exe: &[u8], input_words: &[u32], float_offsets: &[usize], case: u32) {
        let snan_row = input_words.iter().any(|&w| is_snan(w));
        let word = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let mut port = port.to_vec();
        for &o in float_offsets {
            let (p, e) = (word(&port, o), word(exe, o));
            if invalid_operation_pair(e, p) {
                port[o..o + 4].copy_from_slice(&e.to_le_bytes());
            }
        }
        let quiet = |b: &[u8]| {
            let mut b = b.to_vec();
            if snan_row {
                for &o in float_offsets {
                    let mut w = word(&b, o);
                    if (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 {
                        w |= 0x0040_0000;
                    }
                    b[o..o + 4].copy_from_slice(&w.to_le_bytes());
                }
            }
            b
        };
        assert_eq!(quiet(&port), quiet(exe), "case {case}");
    }

    /// The properties a 0x50-byte block holds: volume `+0`, mass `+4`, centre `+0x10`, tensor `+0x20`. The gap `+8..+0x10`
    /// is not a float of the structure.
    fn mp_from(b: &[u8]) -> MassProperties {
        MassProperties {
            volume: f32_at(b, 0),
            mass: f32_at(b, 4),
            com: [f32_at(b, 0x10), f32_at(b, 0x14), f32_at(b, 0x18), f32_at(b, 0x1C)],
            inertia: mat_from(&b[0x20..0x50]),
        }
    }

    /// `mp` written into a copy of `block`: the bytes of the gap `+8..+0x10` stay as they were.
    fn mp_into(mp: &MassProperties, block: &[u8]) -> Vec<u8> {
        let mut out = block.to_vec();
        out[0..4].copy_from_slice(&mp.volume.to_le_bytes());
        out[4..8].copy_from_slice(&mp.mass.to_le_bytes());
        let com: Vec<u8> = mp.com.iter().flat_map(|x| x.to_le_bytes()).collect();
        out[0x10..0x20].copy_from_slice(&com);
        out[0x20..0x50].copy_from_slice(&mat_bytes(&mp.inertia));
        out
    }

    /// The float offsets of a 0x50-byte properties block: all but the gap `+8..+0x10`.
    fn mp_float_offsets() -> Vec<usize> {
        (0..0x50).step_by(4).filter(|o| !(8..0x10).contains(o)).collect()
    }

    /// 0x894390 (`inertia::scale`): the twelve floats of the matrix at ecx, each times the factor.
    #[test]
    fn fn_00894390_scale() {
        let v = load(include_str!("../../tests/fn_vectors/00894390.vec"), "0x00894390");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        for c in ok {
            let mut m = mat_from(&c.inputs[0]);
            scale(&mut m, c.input_f32(1));
            let mut input_words = words(&c.inputs[0]);
            input_words.push(c.input_u32(1));
            let float_offsets: Vec<usize> = (0..48).step_by(4).collect();
            compare(&mat_bytes(&m), &c.outputs[0], &input_words, &float_offsets, c.index);
        }
    }

    /// 0x9469E0 (`inertia::scale_properties`): the mass times the factor, then the tensor's twelve floats through
    /// 0x894390. The volume, the centre and the gap are not written.
    #[test]
    fn fn_009469e0_scale_properties() {
        let v = load(include_str!("../../tests/fn_vectors/009469e0.vec"), "0x009469e0");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        for c in ok {
            let mut mp = mp_from(&c.inputs[0]);
            scale_properties(&mut mp, c.input_f32(1));
            let mut input_words = words(&c.inputs[0]);
            input_words.push(c.input_u32(1));
            compare(&mp_into(&mp, &c.inputs[0]), &c.outputs[0], &input_words, &mp_float_offsets(), c.index);
        }
    }

    /// 0x894770 (`inertia::rotate_tensor`): the tensor at ecx is replaced by the tensor in the rotation's frame. The port
    /// returns the result; the exe writes it back into `this`, which is the captured output.
    #[test]
    fn fn_00894770_rotate_tensor() {
        let v = load(include_str!("../../tests/fn_vectors/00894770.vec"), "0x00894770");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        for c in ok {
            let l = mat_from(&c.inputs[0]);
            let r = mat_from(&c.inputs[1]);
            let port = mat_bytes(&rotate_tensor(&l, &r));
            let mut input_words = words(&c.inputs[0]);
            input_words.extend(words(&c.inputs[1]));
            let float_offsets: Vec<usize> = (0..48).step_by(4).collect();
            compare(&port, &c.outputs[0], &input_words, &float_offsets, c.index);
        }
    }

    /// The tensor shifts 0x946890 and 0x946940: the position `v` (three floats), the mass, the tensor (twelve floats, in
    /// and out). The inputs are the vector's `v`, `m`, `t`; the output is the tensor.
    fn shift_cases(file: &str, function: &str, shift: fn([f32; 4], f32, &mut Mat34)) {
        let v = load(file, function);
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        for c in ok {
            let p = &c.inputs[0];
            let mut t = mat_from(&c.inputs[2]);
            shift([f32_at(p, 0), f32_at(p, 4), f32_at(p, 8), 0.0], c.input_f32(1), &mut t);
            let mut input_words = words(p);
            input_words.push(c.input_u32(1));
            input_words.extend(words(&c.inputs[2]));
            let float_offsets: Vec<usize> = (0..48).step_by(4).collect();
            compare(&mat_bytes(&t), &c.outputs[0], &input_words, &float_offsets, c.index);
        }
    }

    /// 0x946940 (`inertia::shift_from_center`).
    #[test]
    fn fn_00946940_shift_from_center() {
        shift_cases(include_str!("../../tests/fn_vectors/00946940.vec"), "0x00946940", shift_from_center);
    }

    /// 0x946890 (`inertia::shift_to_center`).
    #[test]
    fn fn_00946890_shift_to_center() {
        shift_cases(include_str!("../../tests/fn_vectors/00946890.vec"), "0x00946890", shift_to_center);
    }

    /// 0x9470B0 (`inertia::finish`): the centre of mass T1/T0 into three floats (the fourth is not written), the tensor
    /// from T2 and TP times the density, then the shift to the centre, inlined in the exe (0x947148..0x9471E2).
    ///
    /// OPEN, rows 15 and 45 are not compared: the mass `m` is the signalling NaN `0x7FA00000` and the integrals are zero,
    /// so the centre is the indefinite `0xFFC00000` (0/0, `FDIV` `0x9470B7`) and meets `m` in the shift's products
    /// (`FMULP ST3` `0x94715C`..`0x947162`, `FMUL ST1` `0x9471A0`). Row 15, first differing word: the exe's centre-and-tensor
    /// words are `0xFFC00000`, the port's `0x7FE00000`. The port quiets `m` at `FLD [ESP+4]` as a processor does, so
    /// `0x7FE00000` and `0xFFC00000` meet and the larger significand (the quieted `m`) is kept; the emulator keeps `m`
    /// signalling through the load, so its operation meets a signalling and a quiet NaN and returns the quiet one, the
    /// indefinite. That is the emulator's handling of a signalling NaN, not a rule for quiet ones (the same difference as
    /// row 298 of `008a81d0.vec`); modelling it would mean keeping a signalling NaN through `ld`, which a processor does not.
    /// The test asserts that these two are the only rows left out.
    #[test]
    fn fn_009470b0_finish_all_rows_but_15_and_45() {
        const OPEN_ROWS: [u32; 2] = [15, 45];
        let v = load(include_str!("../../tests/fn_vectors/009470b0.vec"), "0x009470b0");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        assert!(OPEN_ROWS.iter().all(|r| ok.iter().any(|c| c.index == *r)), "the open rows are rows of the file");
        let compare_row = |c: &&mercs2_formats::fn_vectors::Case| {
            let o = &c.inputs[0];
            let mut integrals = Integrals { a: 0, b: 0, c: 0, s: Dwords([0.0; 35]) };
            for k in 0..35 {
                integrals.s[4 * k] = f32_at(o, 4 * k);
            }
            let mut com = [f32_at(&c.inputs[3], 0), f32_at(&c.inputs[3], 4), f32_at(&c.inputs[3], 8), f32_at(&c.inputs[3], 12)];
            let mut t = mat_from(&c.inputs[4]);
            finish(&integrals, c.input_f32(1), c.input_f32(2), &mut com, &mut t);
            let mut input_words = words(o);
            input_words.push(c.input_u32(1));
            input_words.push(c.input_u32(2));
            input_words.extend(words(&c.inputs[3]));
            input_words.extend(words(&c.inputs[4]));
            let com_bytes: Vec<u8> = com.iter().flat_map(|x| x.to_le_bytes()).collect();
            compare(&com_bytes, &c.outputs[0], &input_words, &[0, 4, 8, 12], c.index);
            let float_offsets: Vec<usize> = (0..48).step_by(4).collect();
            compare(&mat_bytes(&t), &c.outputs[1], &input_words, &float_offsets, c.index);
        };
        for c in ok.iter().filter(|c| !OPEN_ROWS.contains(&c.index)) {
            compare_row(c);
        }
        // OPEN 0x9470B0: each open row must still differ; the test fails when the port comes to agree with the exe on one.
        for c in ok.iter().filter(|c| OPEN_ROWS.contains(&c.index)) {
            let differs = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compare_row(c))).is_err();
            assert!(differs, "OPEN 0x9470B0: row {} now agrees with the exe", c.index);
        }
    }

    /// 0x9471F0 (`inertia::aabb`): the vertices' box, the centre (min·½ + max·½) and the extent (max − min), four lanes.
    /// The spec generates the count 0..=8 only (its comment): a signed count below 0 is not a port input.
    #[test]
    fn fn_009471f0_aabb() {
        let v = load(include_str!("../../tests/fn_vectors/009471f0.vec"), "0x009471f0");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        for c in ok {
            let n = c.input_u32(1) as usize;
            let used = &c.inputs[0][..16 * n];
            let points: Vec<[f32; 4]> = used
                .as_chunks::<16>()
                .0
                .iter()
                .map(|p| [f32_at(p, 0), f32_at(p, 4), f32_at(p, 8), f32_at(p, 12)])
                .collect();
            let (center, extent) = aabb(&points);
            let mut input_words = words(used);
            input_words.push(c.input_u32(1));
            let center_bytes: Vec<u8> = center.iter().flat_map(|x| x.to_le_bytes()).collect();
            let extent_bytes: Vec<u8> = extent.iter().flat_map(|x| x.to_le_bytes()).collect();
            let float_offsets = [0, 4, 8, 12];
            compare(&center_bytes, &c.outputs[0], &input_words, &float_offsets, c.index);
            compare(&extent_bytes, &c.outputs[1], &input_words, &float_offsets, c.index);
        }
    }

    /// 0x8BAD00 (`inertia::collision_spheres`, thiscall on the shape): each vertex with w = the radius, sixteen bytes a
    /// vertex, written from the output pointer. The shape's fields are the spec's: the radius, the blocks (the heap
    /// argument) and the count. The spec generates the count 0..=8 only (its comment). The output's unwritten bytes are the
    /// fill the spec gives (0xCD), and the test checks them too.
    #[test]
    fn fn_008bad00_collision_spheres() {
        let v = load(include_str!("../../tests/fn_vectors/008bad00.vec"), "0x008bad00");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        for c in ok {
            let this = &c.inputs[0];
            let rot = &c.inputs[2];
            let n = i32::from_le_bytes([this[0x4C], this[0x4D], this[0x4E], this[0x4F]]);
            let blocks_read = (n.max(0) as usize).div_ceil(4);
            let blocks: Vec<[[f32; 4]; 3]> = rot
                .as_chunks::<0x30>()
                .0
                .iter()
                .map(|b| [0, 1, 2].map(|r| [0, 1, 2, 3].map(|k| f32_at(b, 16 * r + 4 * k))))
                .collect();
            let shape = crate::hkp::shape::ConvexVerticesShape {
                radius: f32_at(this, 0x10),
                aabb_half_extents: [0.0; 4],
                aabb_center: [0.0; 4],
                rotated_vertices: blocks,
                num_vertices: n,
                plane_equations: Vec::new(),
            };
            let out = &c.outputs[0];
            let mut port = vec![0xCD; out.len()];
            for (i, s) in collision_spheres(&shape).iter().enumerate() {
                let bytes: Vec<u8> = s.iter().flat_map(|x| x.to_le_bytes()).collect();
                port[16 * i..16 * i + 16].copy_from_slice(&bytes);
            }
            let mut input_words = words(&this[..0x50]);
            input_words.extend(words(&rot[..0x30 * blocks_read]));
            let float_offsets: Vec<usize> = (0..out.len()).step_by(4).collect();
            compare(&port, out, &input_words, &float_offsets, c.index);
        }
    }

    /// 0x9465C0 (`inertia::sphere`): EAX is 1 and nothing is written for a radius or a mass that is 0 or negative; EAX is 0
    /// and the volume, the mass, the zero centre and the diagonal tensor are written otherwise. The gap `+8..+0x10` is not
    /// written.
    #[test]
    fn fn_009465c0_sphere() {
        let v = load(include_str!("../../tests/fn_vectors/009465c0.vec"), "0x009465c0");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        let mut written = 0;
        for c in ok {
            let exe_eax = words(&c.outputs[0])[0];
            let input = &c.inputs[2];
            let port = match sphere(c.input_f32(0), c.input_f32(1)) {
                Some(mp) => {
                    written += 1;
                    assert_eq!(exe_eax, 0, "case {}: the exe refused a sphere the port writes", c.index);
                    mp_into(&mp, input)
                }
                None => {
                    assert_eq!(exe_eax, 1, "case {}: the port refuses a sphere the exe writes", c.index);
                    input.clone()
                }
            };
            let mut input_words = vec![c.input_u32(0), c.input_u32(1)];
            input_words.extend(words(input));
            compare(&port, &c.outputs[1], &input_words, &mp_float_offsets(), c.index);
        }
        assert!(written > 0, "some case writes a sphere");
    }

    /// 0x946670 (`inertia::box_properties`): a box's properties from its half extents into the 0x50-byte block. EAX is 1
    /// and nothing is written for a mass that is 0 or negative; EAX is 0 and the block is written otherwise. The gap
    /// +8..+0x10 is not written by the exe and the port's block carries the input's bytes there.
    #[test]
    fn fn_00946670_box_properties() {
        let v = load(include_str!("../../tests/fn_vectors/00946670.vec"), "0x00946670");
        let ok: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every case returns");
        assert!(!ok.is_empty());
        let mut written = 0;
        for c in ok {
            let (h_bytes, input) = (&c.inputs[0], &c.inputs[2]);
            let exe_eax = words(&c.outputs[0])[0];
            let h = [f32_at(h_bytes, 0), f32_at(h_bytes, 4), f32_at(h_bytes, 8), 0.0];
            let mut port = input.clone();
            match box_properties(h, c.input_f32(1)) {
                Some(mp) => {
                    written += 1;
                    assert_eq!(exe_eax, 0, "case {}: the exe refused a box the port writes", c.index);
                    port[0..4].copy_from_slice(&mp.volume.to_le_bytes());
                    port[4..8].copy_from_slice(&mp.mass.to_le_bytes());
                    let com: Vec<u8> = mp.com.iter().flat_map(|x| x.to_le_bytes()).collect();
                    port[0x10..0x20].copy_from_slice(&com);
                    port[0x20..0x50].copy_from_slice(&mat_bytes(&mp.inertia));
                }
                None => assert_eq!(exe_eax, 1, "case {}: the port refuses a box the exe writes", c.index),
            }
            // The float words of the input are the extents, the mass and the block; the gap words are not floats.
            let mut input_words = words(h_bytes);
            input_words.push(c.input_u32(1));
            input_words.extend(words(input));
            let float_offsets: Vec<usize> = (0..0x50).step_by(4).filter(|o| !(8..0x10).contains(o)).collect();
            compare(&port, &c.outputs[1], &input_words, &float_offsets, c.index);
        }
        assert!(written > 0, "some case writes a box");
    }

    /// `0x948870` (`convex_vertices`), the refusal path only. The exe refuses when its mass is not above 0 (`fcomp` of 0
    /// with the mass, `test ah, 1`, `jnz 0x948889` at 0x948875..0x94887E): it returns EAX = 1 and writes nothing to
    /// `out` (the path 0x948870..0x948888 holds no store; `sub esp, 0x40` only moves the stack pointer, and the points
    /// buffer is never written). The port returns `None`. The rows whose mass is above 0 end `left` at the allocator (`import:allocator`)
    /// and are not compared here: the 103 returned rows must be exactly the refusals, each compared on EAX, on the
    /// untouched `out` and on the port's `None`.
    #[test]
    fn fn_00948870_convex_vertices_refusal() {
        let v = load(include_str!("../../tests/fn_vectors/00948870.vec"), "0x00948870");
        let refused: Vec<_> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(refused.len(), 103, "the refusal rows of the vectors file");
        for c in refused {
            let word = |b: &[u8]| u32::from_le_bytes(b[..4].try_into().expect("a 4-byte value"));
            let (stride, n) = (word(&c.inputs[1]) as usize, word(&c.inputs[2]) as usize);
            let mass = f32::from_bits(word(&c.inputs[3]));
            assert!(!(mass > 0.0), "case {}: a returned row has a mass above 0", c.index);
            let points: Vec<[f32; 4]> = (0..n)
                .map(|i| core::array::from_fn(|k| f32_at(&c.inputs[0], i * stride + 4 * k)))
                .collect();
            assert!(matches!(convex_vertices(&points, mass), Ok(None)), "case {}: the port does not refuse mass {mass}", c.index);
            assert_eq!(word(&c.outputs[0]), 1, "case {}: EAX on the refusal", c.index);
            assert!(c.outputs[1].iter().all(|&b| b == 0xCD), "case {}: the exe writes out on the refusal", c.index);
        }
    }
}

/// Lane i1_physics_shapes: the exe's own bytes for the matrix products `0x8945F0` and `0x8946F0`, the projection and face
/// integrals `0x946A00` and `0x946DD0` and the element combiner `0x947B60` (`tests/fn_vectors/*.vec`, run by `mercs2_probe
/// fn-vectors`), against the items of this file.
#[cfg(test)]
mod fn_vectors_i1_physics_shapes {
    use super::{combine, face_integrals, multiply_in_place, projection_integrals, transposed_times, Dwords, Element, Integrals, Mat34, MassProperties};
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    fn is_snan(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// The two narrow NaN allowances of BRIEF_LANE.md. The harness's emulator keeps a signalling NaN's bits through `fld
    /// m32` and a real x87 quiets it at the load (INFERRED, Intel's manual): on a row with a signalling NaN input the
    /// top fraction bit of every NaN word is set on both sides. An invalid operation gives `0xFFC00000` on any x86
    /// processor and `0x7FC00000` on the arm64 machine the tests run on: exactly that pair compares equal.
    fn same(exe: u32, port: u32, snan_row: bool) -> bool {
        let quiet = |w: u32| if snan_row && w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 { w | 0x0040_0000 } else { w };
        let (exe, port) = (quiet(exe), quiet(port));
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    fn mat_from(b: &[u8]) -> Mat34 {
        let mut m = [[0.0f32; 4]; 3];
        for (r, row) in m.iter_mut().enumerate() {
            for (k, v) in row.iter_mut().enumerate() {
                *v = f32_at(b, 16 * r + 4 * k);
            }
        }
        m
    }

    fn check_mat(case: u32, exe: &[u8], port: &Mat34, snan_row: bool) {
        for (r, row) in port.iter().enumerate() {
            for (k, v) in row.iter().enumerate() {
                let (e, p) = (word(exe, 16 * r + 4 * k), v.to_bits());
                assert!(same(e, p, snan_row), "case {case}: row {r} lane {k}: exe {e:#010x}, port {p:#010x}");
            }
        }
    }

    /// The x, y, z words of the rows of a matrix block (the lanes the matrix products read).
    fn xyz(b: &[u8]) -> Vec<u32> {
        (0..3).flat_map(|r| (0..3).map(move |k| word(b, 16 * r + 4 * k))).collect()
    }

    /// `0x8946F0`: this = this · m, the twelve floats stored back, on every row.
    #[test]
    fn fn_008946f0_multiply_in_place() {
        let v = load(include_str!("../../tests/fn_vectors/008946f0.vec"), "0x008946f0");
        assert_eq!(v.cases.len(), 519);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let mut this = mat_from(&c.inputs[0]);
            multiply_in_place(&mut this, &mat_from(&c.inputs[1]));
            let snan = xyz(&c.inputs[0]).into_iter().chain(xyz(&c.inputs[1])).any(is_snan);
            check_mat(c.index, &c.outputs[1], &this, snan);
        }
    }

    /// `0x8945F0`: the result = the rows of b transposed times a, on every row.
    #[test]
    fn fn_008945f0_transposed_times() {
        let v = load(include_str!("../../tests/fn_vectors/008945f0.vec"), "0x008945f0");
        assert_eq!(v.cases.len(), 520);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let out = transposed_times(&mat_from(&c.inputs[1]), &mat_from(&c.inputs[2]));
            let snan = xyz(&c.inputs[1]).into_iter().chain(xyz(&c.inputs[2])).any(is_snan);
            check_mat(c.index, &c.outputs[1], &out, snan);
        }
    }

    fn triangle(b: &[u8]) -> [[f32; 4]; 3] {
        [0, 1, 2].map(|i| [f32_at(b, 16 * i), f32_at(b, 16 * i + 4), f32_at(b, 16 * i + 8), 0.0])
    }

    fn integrals_of(obj: &[u8]) -> Integrals {
        let mut s = Dwords([0.0f32; 35]);
        for k in 0..35 {
            s[4 * k] = f32_at(obj, 4 * k);
        }
        Integrals { a: word(obj, 0) as usize, b: word(obj, 4) as usize, c: word(obj, 8) as usize, s }
    }

    /// The object's words 3..35 (the floats from `+0xC`) of the exe's capture against the port's, and the words the exe
    /// does not write (the axes at `+0`..`+8`, the word at `+0x8C`) unchanged.
    fn check_integrals(case: u32, input: &[u8], exe: &[u8], port: &Integrals, snan_row: bool) {
        for w in [0, 1, 2, 35] {
            assert_eq!(word(exe, 4 * w), word(input, 4 * w), "case {case}: word {w} is not written");
        }
        for k in 3..35 {
            let (e, p) = (word(exe, 4 * k), port.s[4 * k].to_bits());
            assert!(same(e, p, snan_row), "case {case}: +{:#x}: exe {e:#010x}, port {p:#010x}", 4 * k);
        }
    }

    /// `0x946A00`: the ten projection integrals at `+0xC`..`+0x30`, on every row.
    #[test]
    fn fn_00946a00_projection_integrals() {
        let v = load(include_str!("../../tests/fn_vectors/00946a00.vec"), "0x00946a00");
        assert_eq!(v.cases.len(), 395);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let mut o = integrals_of(&c.inputs[0]);
            let p = triangle(&c.inputs[1]);
            projection_integrals(&mut o, &p);
            let snan = p.iter().flat_map(|q| q[..3].iter()).any(|x| is_snan(x.to_bits()));
            check_integrals(c.index, &c.inputs[0], &c.outputs[1], &o, snan);
        }
    }

    /// `0x946DD0`: the projection integrals and the face integrals at `+0x34`..`+0x60`, on every row.
    #[test]
    fn fn_00946dd0_face_integrals() {
        let v = load(include_str!("../../tests/fn_vectors/00946dd0.vec"), "0x00946dd0");
        assert_eq!(v.cases.len(), 440);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let mut o = integrals_of(&c.inputs[0]);
            let p = triangle(&c.inputs[1]);
            let n = [f32_at(&c.inputs[2], 0), f32_at(&c.inputs[2], 4), f32_at(&c.inputs[2], 8), 0.0];
            face_integrals(&mut o, &p, &n);
            let snan = p.iter().flat_map(|q| q[..3].iter()).chain(n[..3].iter()).any(|x| is_snan(x.to_bits()));
            check_integrals(c.index, &c.inputs[0], &c.outputs[1], &o, snan);
        }
    }

    fn element_of(b: &[u8]) -> Element {
        Element {
            mp: MassProperties {
                volume: f32_at(b, 0),
                mass: f32_at(b, 4),
                com: [f32_at(b, 0x10), f32_at(b, 0x14), f32_at(b, 0x18), f32_at(b, 0x1C)],
                inertia: mat_from(&b[0x20..0x50]),
            },
            rotation: mat_from(&b[0x50..0x80]),
            translation: [f32_at(b, 0x80), f32_at(b, 0x84), f32_at(b, 0x88), f32_at(b, 0x8C)],
        }
    }

    /// `0x947B60`: the combined mass properties of the elements (EAX 0, out written) or the refusal (EAX 1, out untouched),
    /// on every row.
    #[test]
    fn fn_00947b60_combine() {
        let v = load(include_str!("../../tests/fn_vectors/00947b60.vec"), "0x00947b60");
        assert_eq!(v.cases.len(), 896);
        let (mut combined, mut refused) = (0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let count = word(&c.inputs[0], 4) as i32;
            let elems = &c.inputs[1];
            let elements: Vec<Element> = (0..count.max(0) as usize).map(|i| element_of(&elems[0x90 * i..0x90 * (i + 1)])).collect();
            let snan = (0..count.max(0) as usize).any(|i| {
                let e = &elems[0x90 * i..0x90 * (i + 1)];
                [0, 4, 0x10, 0x14, 0x18].into_iter().chain((0x20..0x90).step_by(4)).any(|o| is_snan(word(e, o)))
            });
            let exe_out = &c.outputs[1];
            let mut want = vec![0xCD; 0x50];
            let eax = word(&c.outputs[0], 0);
            match combine(&elements) {
                Some(mp) => {
                    combined += 1;
                    assert_eq!(eax, 0, "case {}: the exe refused what the port combines", c.index);
                    want[0..4].copy_from_slice(&mp.volume.to_le_bytes());
                    want[4..8].copy_from_slice(&mp.mass.to_le_bytes());
                    for (k, x) in mp.com.iter().enumerate() {
                        want[0x10 + 4 * k..0x14 + 4 * k].copy_from_slice(&x.to_le_bytes());
                    }
                    for (r, row) in mp.inertia.iter().enumerate() {
                        for (k, x) in row.iter().enumerate() {
                            want[0x20 + 16 * r + 4 * k..0x24 + 16 * r + 4 * k].copy_from_slice(&x.to_le_bytes());
                        }
                    }
                }
                None => {
                    refused += 1;
                    assert_eq!(eax, 1, "case {}: the port refuses what the exe combines", c.index);
                }
            }
            for k in 0..0x14 {
                let (e, p) = (word(exe_out, 4 * k), word(&want, 4 * k));
                assert!(same(e, p, snan), "case {}: out word {k}: exe {e:#010x}, port {p:#010x}", c.index);
            }
        }
        assert!(combined > 0 && refused > 0, "rows that combine ({combined}) and rows that refuse ({refused}) both occur");
    }
}

/// Lane i2_physics_02b: the exe's own bytes for the volume integrals `0x947F50` and the cylinder `0x94A540`
/// (`tests/fn_vectors/*.vec`, run by `mercs2_probe fn-vectors`), against the items of this file.
#[cfg(test)]
mod fn_vectors_i2_physics_02b {
    use super::{cylinder, volume_integrals, CylinderOutcome};
    use crate::hkp::geometry::ConvexGeometry;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    fn is_snan(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// The two narrow NaN allowances of BRIEF_LANE.md. The harness's emulator keeps a signalling NaN's bits through `fld
    /// m32` and a real x87 quiets it at the load (INFERRED, Intel's manual): on a row with a signalling NaN input the
    /// top fraction bit of every NaN word is set on both sides. An invalid operation gives `0xFFC00000` on any x86
    /// processor and `0x7FC00000` on the arm64 machine the tests run on: exactly that pair compares equal.
    fn same(exe: u32, port: u32, snan_row: bool) -> bool {
        let quiet = |w: u32| if snan_row && w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 { w | 0x0040_0000 } else { w };
        let (exe, port) = (quiet(exe), quiet(port));
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// `0x947F50`: the geometry's vertices (stride 0x10) and triangles (three dword indices) as the exe reads them, the
    /// shift; every word the exe wrote of the integrals object against the port's, on every row.
    #[test]
    fn fn_00947f50_volume_integrals() {
        let v = load(include_str!("../../tests/fn_vectors/00947f50.vec"), "0x00947f50");
        assert_eq!(v.cases.len(), 574);
        let (mut with_triangles, mut axes_seen) = (0, [false; 3]);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (obj, geom, shift, vtx, idx) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &c.inputs[4]);
            let count = word(geom, 16) as i32;
            let vertices: Vec<[f32; 4]> = (0..4).map(|i| [0, 1, 2, 3].map(|k| f32_at(vtx, 16 * i + 4 * k))).collect();
            let triangles: Vec<[u32; 3]> = (0..count.max(0) as usize).map(|i| [0, 1, 2].map(|k| word(idx, 12 * i + 4 * k))).collect();
            let g = ConvexGeometry { vertices, triangles, planes: Vec::new() };
            let shift = [0, 1, 2, 3].map(|k| f32_at(shift, 4 * k));
            let o = volume_integrals(&g, shift);
            let snan = g.vertices.iter().flatten().chain(shift.iter()).any(|x| is_snan(x.to_bits()));
            let exe = &c.outputs[0];
            let port = |k: usize| match k {
                0 => o.a as u32,
                1 => o.b as u32,
                2 => o.c as u32,
                _ => o.s[4 * k].to_bits(),
            };
            for k in 0..35 {
                let e = word(exe, 4 * k);
                if e == word(obj, 4 * k) {
                    continue;
                }
                assert!(same(e, port(k), snan), "case {}: +{:#x}: exe {e:#010x}, port {:#010x}", c.index, 4 * k, port(k));
            }
            if count > 0 && word(exe, 0x34) != word(obj, 0x34) {
                with_triangles += 1;
                axes_seen[word(exe, 8) as usize % 3] = true;
            }
        }
        assert!(with_triangles > 100, "rows with a non-degenerate triangle: {with_triangles}");
        assert!(axes_seen.iter().all(|&s| s), "every axis C occurs: {axes_seen:?}");
    }

    /// `0x94A540`: the cylinder's refusal (EAX 1, `out` untouched), its combiner's refusal (EAX 0, `out` untouched) and
    /// its properties (EAX 0; volume, mass, centre of mass and tensor written), on every row.
    #[test]
    fn fn_0094a540_cylinder() {
        let v = load(include_str!("../../tests/fn_vectors/0094a540.vec"), "0x0094a540");
        assert_eq!(v.cases.len(), 294);
        let (mut refused, mut properties) = (0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let vec4 = |b: &[u8]| [0, 1, 2, 3].map(|k| f32_at(b, 4 * k));
            let (a, b) = (vec4(&c.inputs[0]), vec4(&c.inputs[1]));
            let (r, m) = (f32_at(&c.inputs[2], 0), f32_at(&c.inputs[3], 0));
            let snan = a.iter().chain(b.iter()).chain([r, m].iter()).any(|x| is_snan(x.to_bits()));
            let mut want = vec![0xCD; 0x50];
            let eax = match cylinder(a, b, r, m) {
                CylinderOutcome::Refused => {
                    refused += 1;
                    1
                }
                CylinderOutcome::Uncombined => 0,
                CylinderOutcome::Properties(mp) => {
                    properties += 1;
                    want[0..4].copy_from_slice(&mp.volume.to_le_bytes());
                    want[4..8].copy_from_slice(&mp.mass.to_le_bytes());
                    for (k, x) in mp.com.iter().enumerate() {
                        want[0x10 + 4 * k..0x14 + 4 * k].copy_from_slice(&x.to_le_bytes());
                    }
                    for (r, row) in mp.inertia.iter().enumerate() {
                        for (k, x) in row.iter().enumerate() {
                            want[0x20 + 16 * r + 4 * k..0x24 + 16 * r + 4 * k].copy_from_slice(&x.to_le_bytes());
                        }
                    }
                    0
                }
            };
            assert_eq!(word(&c.outputs[0], 0), eax, "case {}: EAX", c.index);
            for k in 0..0x14 {
                let (e, p) = (word(&c.outputs[1], 4 * k), word(&want, 4 * k));
                assert!(same(e, p, snan), "case {}: out word {k}: exe {e:#010x}, port {p:#010x}", c.index);
            }
        }
        assert!(refused > 0 && properties > 0, "refusals ({refused}) and properties ({properties}) both occur");
    }
}

/// Job mass_c060: the exe's own bytes for the element constructor `0x94BD90`, the capsule `0x949B80`, the hull `0x948370`
/// and the vertex cloud `0x948870` (`tests/fn_vectors/*.vec`, run by `mercs2_probe fn-vectors`), against the items of this
/// file.
#[cfg(test)]
mod fn_vectors_mass_c060 {
    use super::{capsule, convex_vertices, hull_properties, Element, MassProperties};
    use crate::hkp::geometry::ConvexGeometry;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    fn is_snan(w: u32) -> bool {
        w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
    }

    /// The two narrow NaN allowances of BRIEF_LANE.md. The harness's emulator keeps a signalling NaN's bits through `fld
    /// m32` and a real x87 quiets it at the load (INFERRED, Intel's manual): on a row with a signalling NaN input the
    /// top fraction bit of every NaN word is set on both sides. An invalid operation gives `0xFFC00000` on any x86
    /// processor and `0x7FC00000` on the arm64 machine the tests run on: exactly that pair compares equal.
    fn same(exe: u32, port: u32, snan_row: bool) -> bool {
        let quiet = |w: u32| if snan_row && w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 { w | 0x0040_0000 } else { w };
        let (exe, port) = (quiet(exe), quiet(port));
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// The 0x50 bytes of an `hkpMassProperties` as the exe leaves them: volume `+0`, mass `+4`, centre `+0x10`, tensor
    /// `+0x20`; `base` supplies the words the exe does not write.
    fn mass_properties_bytes(mp: &MassProperties, base: &[u8]) -> Vec<u8> {
        let mut want = base[..0x50].to_vec();
        want[0..4].copy_from_slice(&mp.volume.to_le_bytes());
        want[4..8].copy_from_slice(&mp.mass.to_le_bytes());
        for (k, x) in mp.com.iter().enumerate() {
            want[0x10 + 4 * k..0x14 + 4 * k].copy_from_slice(&x.to_le_bytes());
        }
        for (r, row) in mp.inertia.iter().enumerate() {
            for (k, x) in row.iter().enumerate() {
                want[0x20 + 16 * r + 4 * k..0x24 + 16 * r + 4 * k].copy_from_slice(&x.to_le_bytes());
            }
        }
        want
    }

    fn compare(case: u32, exe: &[u8], want: &[u8], words: usize, snan: bool) {
        for k in 0..words {
            let (e, p) = (word(exe, 4 * k), word(want, 4 * k));
            assert!(same(e, p, snan), "case {case}: out word {k:#x}: exe {e:#010x}, port {p:#010x}");
        }
    }

    /// `0x94BD90`: the element's 0x90 bytes: the properties' and the transform's floats 0, the rotation's diagonal 1, the
    /// words at `+8` and `+0xC` as the buffer held them.
    #[test]
    fn fn_0094bd90_element_constructor() {
        let v = load(include_str!("../../tests/fn_vectors/0094bd90.vec"), "0x0094bd90");
        assert_eq!(v.cases.len(), 1);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let e = Element::new();
            let mut want = mass_properties_bytes(&e.mp, &c.inputs[0]);
            want.resize(0x90, 0);
            for (r, row) in e.rotation.iter().enumerate() {
                for (k, x) in row.iter().enumerate() {
                    want[0x50 + 16 * r + 4 * k..0x54 + 16 * r + 4 * k].copy_from_slice(&x.to_le_bytes());
                }
            }
            for (k, x) in e.translation.iter().enumerate() {
                want[0x80 + 4 * k..0x84 + 4 * k].copy_from_slice(&x.to_le_bytes());
            }
            assert_eq!(c.outputs[0].len(), 0x90);
            compare(c.index, &c.outputs[0], &want, 0x24, false);
        }
    }

    /// `0x949B80`: the capsule's refusal (EAX 1, `out` untouched), the combiner's refusal (EAX 0, `out` untouched) and its
    /// properties (EAX 0; volume, mass, centre of mass and tensor written), on every row.
    #[test]
    fn fn_00949b80_capsule() {
        let v = load(include_str!("../../tests/fn_vectors/00949b80.vec"), "0x00949b80");
        assert_eq!(v.cases.len(), 296);
        let (mut refused, mut uncombined, mut properties) = (0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let vec4 = |b: &[u8]| [0, 1, 2, 3].map(|k| f32_at(b, 4 * k));
            let (a, b) = (vec4(&c.inputs[0]), vec4(&c.inputs[1]));
            let (r, m) = (f32_at(&c.inputs[2], 0), f32_at(&c.inputs[3], 0));
            let snan = a.iter().chain(b.iter()).chain([r, m].iter()).any(|x| is_snan(x.to_bits()));
            let above = |x: f32| x.is_nan() || 0.0 < x;
            let eax = u32::from(!above(m) || !above(r));
            let mut want = vec![0xCD; 0x50];
            match capsule(a, b, r, m) {
                None if eax == 1 => refused += 1,
                None => uncombined += 1,
                Some(mp) => {
                    properties += 1;
                    want = mass_properties_bytes(&mp, &want);
                }
            }
            assert_eq!(word(&c.outputs[0], 0), eax, "case {}: EAX", c.index);
            compare(c.index, &c.outputs[1], &want, 0x14, snan);
        }
        assert!(refused > 0 && properties > 100, "refusals ({refused}) and properties ({properties}) both occur ({uncombined} uncombined)");
    }

    /// `0x948370`: the hull's properties of six vertices and up to eight triangles, every word of `out` on every row.
    #[test]
    fn fn_00948370_hull_properties() {
        let v = load(include_str!("../../tests/fn_vectors/00948370.vec"), "0x00948370");
        assert_eq!(v.cases.len(), 691);
        let (mut volumes, mut boxes) = (0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            let (geom, mass, vtx, idx) = (&c.inputs[0], f32_at(&c.inputs[1], 0), &c.inputs[3], &c.inputs[4]);
            assert_eq!(word(geom, 4), 6, "case {}: six vertices", c.index);
            let vertices: Vec<[f32; 4]> = (0..6).map(|i| [0, 1, 2, 3].map(|k| f32_at(vtx, 16 * i + 4 * k))).collect();
            let triangles: Vec<[u32; 3]> = (0..word(geom, 16) as usize).map(|i| [0, 1, 2].map(|k| word(idx, 12 * i + 4 * k))).collect();
            let g = ConvexGeometry { vertices, triangles, planes: Vec::new() };
            let snan = g.vertices.iter().flatten().chain([mass].iter()).any(|x| is_snan(x.to_bits()));
            let want = mass_properties_bytes(&hull_properties(&g, mass), &[0; 0x50]);
            compare(c.index, &c.outputs[0], &want, 0x14, snan);
            if f32_at(&c.outputs[0], 0) > 0.0 {
                volumes += 1;
            } else {
                boxes += 1;
            }
        }
        assert!(volumes > 100 && boxes > 10, "rows with a hull volume ({volumes}) and with the box's ({boxes})");
    }

    /// `0x948870` with its continuation `0x948889`: the refusal (EAX 1, `out` untouched) and the hull of eight points (EAX 0,
    /// `out` as the hull's properties with the mass). The port's createConvexGeometry refuses the paths no car's points take
    /// (an `Err`): those rows are not compared and are counted.
    #[test]
    fn fn_00948870_cloud_convex_vertices() {
        let v = load(include_str!("../../tests/fn_vectors/00948870_cloud.vec"), "0x00948870");
        assert_eq!(v.cases.len(), 45);
        let (mut refused, mut compared, mut not_ported) = (0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
            assert_eq!((word(&c.inputs[1], 0), word(&c.inputs[2], 0)), (16, 8), "case {}: stride 16, eight points", c.index);
            let points: Vec<[f32; 4]> = (0..8).map(|i| [0, 1, 2, 3].map(|k| f32_at(&c.inputs[0], 16 * i + 4 * k))).collect();
            let mass = f32_at(&c.inputs[3], 0);
            let snan = points.iter().flatten().chain([mass].iter()).any(|x| is_snan(x.to_bits()));
            let mut want = vec![0; 0x50];
            let eax = match convex_vertices(&points, mass) {
                Err(_) => {
                    not_ported += 1;
                    continue;
                }
                Ok(None) => {
                    refused += 1;
                    1
                }
                Ok(Some(mp)) => {
                    compared += 1;
                    want = mass_properties_bytes(&mp, &want);
                    0
                }
            };
            assert_eq!(word(&c.outputs[0], 0), eax, "case {}: EAX", c.index);
            compare(c.index, &c.outputs[1], &want, 0x14, snan);
        }
        assert!(refused > 0 && compared > 20, "refusals ({refused}) and hulls ({compared}) compared, {not_ported} rows the port does not take");
    }
}
