//! hkpInertiaTensorComputer as pc-v10 runs it for the winch cable's segment capsules: the mass properties of a shape
//! (`0x94BC10` → `0x94BAF0` → `0x94AF80`), the capsule's (`0x949B80`: a cylinder and two hemispheres), and the
//! combination of mass elements (`0x947B60`). x87 code throughout: every value is evaluated in `f64` and rounded where
//! the code stores a float ([`super::x87`]).
//!
//! A new file: the inertia computer is its own Havok utility (its own data, the mass properties and their elements),
//! which no other module of `hkp` holds; `body.rs` refuses the path that asks it (`COMPUTE_INERTIA`).
//!
//! Ported: the capsule arm (shape type 6, `0x94B4AC`). The dispatcher's other arms are not: the convex-vertices arm
//! (type 7, `0x94B093` → `0x948870`: the hull `0x906AD0`, then `0x948370` with `0x9471F0`, `0x946670`, `0x947F50`,
//! `0x9470B0`) is what the winch's hook needs next; [`shape_mass_properties`] answers an error naming the arm for every
//! type but the capsule.
//!
//! The capsule's rotation (`0x88D400`, `0x88D070`) takes the x87 `fsin`/`fcos` of half an angle and `0x41F110`'s
//! `acos`; here they are the host's `f64` functions, whose result is stored as a float at once. For the cable's
//! capsule, whose axis is the y axis, the angle is acos(0) and both agree with the exe ([`tests`]).

use super::shape::CapsuleShape;
use super::x87::{fsqrt, ld, st};

/// A 3×4 matrix as the exe stores one: three rows of four floats (for a rotation, its three columns).
pub type Mat34 = [[f32; 4]; 3];

/// `hkpMassProperties` (0x50 bytes): `+0` volume, `+4` mass, `+0x10` centre of mass, `+0x20` inertia tensor.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MassProperties {
    pub volume: f32,
    pub mass: f32,
    pub com: [f32; 4],
    pub inertia: Mat34,
}

/// `hkpMassElement` (0x90 bytes): the properties (`+0`) and the transform they are placed by (`+0x50`: rotation, then
/// the translation at `+0x80`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Element {
    mp: MassProperties,
    rotation: Mat34,
    translation: [f32; 4],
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

/// `0x894390` (`this` = the matrix, the factor): each of the twelve floats times the factor.
fn scale(m: &mut Mat34, s: f32) {
    for row in m.iter_mut() {
        for v in row.iter_mut() {
            *v = st(ld(*v) * ld(s));
        }
    }
}

/// `0x9469E0` (EAX = the properties, the factor): the mass and the inertia times the factor.
fn scale_properties(mp: &mut MassProperties, s: f32) {
    mp.mass = st(ld(s) * ld(mp.mass));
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
/// c2·m22); w 0.
fn row_times(c: [f32; 3], m: &Mat34) -> [f32; 4] {
    let (c0, c1, c2) = (ld(c[0]), ld(c[1]), ld(c[2]));
    let a = |j: usize, k: usize| ld(m[j][k]);
    [
        st((c0 * a(0, 0) + c1 * a(1, 0)) + c2 * a(2, 0)),
        st((c1 * a(1, 1) + c0 * a(0, 1)) + c2 * a(2, 1)),
        st((c0 * a(0, 2) + c1 * a(1, 2)) + c2 * a(2, 2)),
        0.0,
    ]
}

/// `0x894770` (`this` = the tensor, the transform): the tensor into the transform's frame. `0x8945F0`: the rotation
/// transposed (`0x893AD0`), each of its rows times the tensor (rows 2, 1, 0); then `0x894500`: each row of that times
/// the rotation.
fn rotate_tensor(l: &Mat34, r: &Mat34) -> Mat34 {
    let mut tmp = [[0.0f32; 4]; 3];
    for k in (0..3).rev() {
        tmp[k] = row_times([r[0][k], r[1][k], r[2][k]], l);
    }
    let mut out = [[0.0f32; 4]; 3];
    for k in (0..3).rev() {
        out[k] = row_times([tmp[k][0], tmp[k][1], tmp[k][2]], r);
    }
    out
}

/// `0x946890(v, m, I)`: the tensor shifted by the mass `m` at `v` toward its centre of mass: the diagonal less
/// m·(the other two squared), the products more m·(their two); each written to both of its places.
fn shift_to_center(v: [f32; 4], m: f32, t: &mut Mat34) {
    let (x, y, z, m) = (ld(v[0]), ld(v[1]), ld(v[2]), ld(m));
    t[0][0] = st(ld(t[0][0]) - (y * y + z * z) * m);
    t[1][1] = st(ld(t[1][1]) - (x * x + z * z) * m);
    t[2][2] = st(ld(t[2][2]) - (x * x + y * y) * m);
    let xy = st(((x * m) * y) + ld(t[0][1]));
    t[0][1] = xy;
    t[1][0] = xy;
    let yz = st(((m * y) * z) + ld(t[1][2]));
    t[1][2] = yz;
    t[2][1] = yz;
    let zx = st(((m * z) * x) + ld(t[2][0]));
    t[2][0] = zx;
    t[0][2] = zx;
}

/// `0x946940(d, m, I)`: the tensor carried by the mass `m` to the distance `d`: the diagonal more m·(the other two
/// squared), the products less m·(their two).
fn shift_from_center(d: [f32; 4], m: f32, t: &mut Mat34) {
    let (x, y, z, m) = (ld(d[0]), ld(d[1]), ld(d[2]), ld(m));
    t[0][0] = st(ld(t[0][0]) + (y * y + z * z) * m);
    t[1][1] = st(ld(t[1][1]) + (x * x + z * z) * m);
    t[2][2] = st(ld(t[2][2]) + (x * x + y * y) * m);
    let xy = st(ld(t[0][1]) - (x * m) * y);
    t[0][1] = xy;
    t[1][0] = xy;
    let yz = st(ld(t[1][2]) - (y * m) * z);
    t[1][2] = yz;
    t[2][1] = yz;
    let zx = st(ld(t[2][0]) - (z * m) * x);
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
    let i = st(((rr * mm) * rr) * TWO_FIFTHS);
    let mut inertia = [[0.0f32; 4]; 3];
    for (k, row) in inertia.iter_mut().enumerate() {
        row[k] = i;
    }
    Some(MassProperties { volume: st(((rr * SPHERE_VOLUME) * rr) * rr), mass: m, com: [0.0; 4], inertia })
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
    let lane = |k: usize| st(ld(st(ld(a[k]) + ld(b[k]))) * HALF);
    let center = [lane(0), lane(1), lane(2), lane(3)];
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

/// The shapes [`shape_mass_properties`] takes: the dispatcher's arm is chosen by the shape's type `+0xC` (byte table
/// `0x94B6C0`, jumps `0x94B688`).
pub enum MassShape<'a> {
    /// Type 6, the arm `0x94B4AC`.
    Capsule(&'a CapsuleShape),
    /// Any other type, by its type byte: its arm is not ported.
    Other(u8),
}

/// `0x94BAF0(shape, mass, &out)`: the properties of `shape` at density 1 (`0x94AF80` with the identity transform: the
/// arm's properties at mass 1, times their volume, `0x9469E0`, combined with the zero accumulator, `0x947B60`), then
/// scaled to `mass` (`mass / volume`, `0x94BBD9`). A volume of 0 leaves the output zero (`0x94B511`, `0x94BBD7`).
pub fn shape_mass_properties(shape: MassShape<'_>, mass: f32) -> Result<MassProperties, String> {
    let mp = match shape {
        MassShape::Capsule(c) => capsule(c.vertex_a, c.vertex_b, c.radius, 1.0).unwrap_or_default(),
        MassShape::Other(t) => return Err(format!("0x94AF80: the mass properties of shape type {t} (its arm of the jump table 0x94B688) are not ported; only the capsule's (type 6, 0x949B80) is")),
    };
    if mp.volume == 0.0 {
        return Ok(MassProperties::default());
    }
    let mut mp = mp;
    let volume = mp.volume;
    scale_properties(&mut mp, volume);
    let zero = Element { mp: MassProperties::default(), rotation: IDENTITY, translation: [0.0; 4] };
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

    /// Another shape type is named, not answered.
    #[test]
    fn the_convex_vertices_arm_is_named() {
        let e = shape_mass_properties(MassShape::Other(7), 320.0).unwrap_err();
        assert!(e.contains("0x94AF80") && e.contains("type 7"), "{e}");
    }
}
