//! Havok's convex geometry from points as the P2b hull `0x4363A0` builds it: createConvexGeometry
//! `0x906AD0` (`0x905C00` → `0x93F7C0`), then the `hkpConvexVerticesShape` ctor `0x8BBAF0` on the vertices
//! and planes it leaves.
//!
//! `0x906AD0(&{points, n, 0x10}, &geometry, &planes, 1)` (`0x436B8D`): `0x905C00` hands 16-aligned points
//! with stride 0x10 straight to `0x93F7C0(points, n, builder, geometry, 1)` (`0x905C0B`–`0x905C2B`), whose
//! tolerance block starts at its `[esp+0xC]` (stores `0x93F7D0`–`0x93F85E`): byte 0 = 0 (`0x93F824`),
//! byte 1 = 0 (`0x93F82D`), byte 2 = (the last argument == 2) (`0x93F7F2`, `0x93F801`; 0 here, the
//! argument is 1, `0x436B53`), `+4` = f32 `[0xB5A20C]` (2e-5, the weld tolerance), `+8` = `[0xB5A208]`,
//! `+0xC` = `[0xBEAB0C]`, `+0x20` = `[0xB5A204]`, `+0x30` = `[0xB5A20C]` (the members the hull builder
//! reads, [`TOL_8`], [`TOL_C`], [`TOL_20`], [`TOL_30`]).
//!
//! Ported, in the exe's order ([`geometry_hull`], [`hull`]):
//! 1. `0x93F7C0`: the points copied (`fld`/`fstp` per lane, `0x93F870`–`0x93F8BF`), sorted by
//!    [`less_xyz`] with the quicksort `0x936AF0` when there are two or more (`0x93F8C5`–`0x93F8D9`), welded
//!    ([`weld`] with `+4`, `0x93F8E1`–`0x93F8F3`).
//! 2. `0x93F630` (the geometry's vertex count set to 0 by its SecuROM split `0x93F644` → `[0x245551C]` =
//!    `0x433C72`, `mov dword [esi+4], 0`, back to `0x93F64B`, `jle 0x93F69A`): the welded points copied into
//!    the geometry's vertices (`0x93F653`–`0x93F698`); byte 1 = 0 skips `0x9389C0` (`0x93F69D`); sorted again
//!    (`0x93F6B6`–`0x93F6CC`) and welded again (`0x93F6D4`–`0x93F6E1`); byte 2 = 0 skips `0x93B2B0`
//!    (`0x93F6E9`); the hull loop zeroes every w lane (`0x93F72F`–`0x93F740`) and calls the hull builder
//!    `0x93F190` (`0x93F757`).
//! 3. The hull builder `0x93F190` ([`build`]): a divide and conquer over the x-sorted points, the two-point
//!    base hull `0x93FF90` ([`base_hull`]) and the merge `0x93E560` ([`merge`]) with its callees. Its hull is
//!    a half-edge list ([`Edge`]).
//! 4. The rest of `0x93F630`'s loop ([`hull_loop`]): [`reduce`] `0x93D2B0` (the vertices cut down to the
//!    hull's, the edges renumbered), [`keep_zero_w`] `0x9399E0`, and the second pass of the loop, which runs
//!    the hull builder again on what is left (w zeroed again, `0x93F72F`).
//! 5. The validity test `0x943290` ([`validity`], with the planes `0x93C0B0`, `0x942FE0`, `0x942DD0`,
//!    `0x942D00`), back in `0x906AD0` the triangles `0x93D550` ([`triangles`]) and the planes `0x93D620`
//!    ([`planes`]) ([`convex_geometry`]).
//! 6. The `hkpConvexVerticesShape` ctor `0x8BBAF0` ([`convex_vertices`], with `0x8BB460` and the box
//!    `0x8CFC30`, [`aabb`]).
//!
//! The quicksort `0x936AF0` has the control flow of [`super::sort::hoare_quicksort`] (pivot item
//! `(lo + hi) >> 1` copied once per pass, `0x936B00`–`0x936B2E`; the exchange `0x936BCD`–`0x936C25`; the
//! recursion on (lo, j) and the loop on (i, hi), `0x936C3A`–`0x936C59`). Its copies and the exchange are
//! `fld`/`fstp dword` of each lane, which keep every float but a signalling NaN; the points are products of
//! x87 and SSE arithmetic (`0x4363A0`), which make no signalling NaN. The hull builder's two quicksorts
//! `0x93FD80` (8-byte items) and `0x93FBF0` (20-byte items) have the same control flow (`0x93FD90`–`0x93FE84`,
//! `0x93FC00`–`0x93FD66`) and move their items with integer moves.
//!
//! The hull builder's arithmetic is x87 at the main thread's 53 bits ([`super::x87`]); it is ported
//! instruction by instruction on a model of the x87 stack ([`Fpu`]), so every `fstp dword` rounds where the
//! exe's does. `_CIsqrt` (`0x9EE730` → MSVCR80) is `fsqrt` at 53 bits under the control word `0x27F`.
//!
//! The hull builder's ported code is the code the exe runs on the 95 car inputs and the two weld rows of the gate
//! (its coverage, `vehicle_bodies/gate/car_hull_builder.py`), with the arms the retries reach: a branch the exe
//! never takes there, in either direction, ends in an error naming the address ([`path`]). The hkArray growth arms (no array outgrows its
//! inline storage there) are such errors too, at the exe's own capacity. Not modelled: the thread memory the
//! merge takes its step lists (0x150 bytes each, `0x93E6D3`), `0x93D6A0` its maps and `0x93D2B0` its map
//! from; its overflow arms (`0x93E6F7`, `0x93D6EC`, `0x93D75C`, `0x93D314`) and `0x93D2B0`'s free arm
//! (`0x93D3F2`) depend on the running thread's free stack area, which no gate input reaches.
//!
//! When the validity test refuses the hull, `0x93F7C0` builds it again up to three times ([`checked_hull`]) with
//! the block's bytes 0 and 1 set: the vertices are moved into a unit box and back ([`normalize`], [`restore`])
//! and `0x93B890` drops the vertices inside flat patches and along lines ([`simplify`]). Not ported: the planar
//! path `0x93F96B` of mode 2.

use super::inertia::multiply_in_place;
use super::shape::ConvexVerticesShape;
use super::sort::hoare_quicksort;
use super::x87::{fadd, fdiv, fmul, fsqrt, fsub, ld, nan, st};
use std::cell::Cell;

/// `[0xB5A20C]`: the tolerance block's `+4`, the squared distance under which [`weld`] merges two points.
const WELD_TOLERANCE: u32 = 0x37A7_C5AC;
/// `qword [0xB57FB0]`: how far below a point's x [`weld`] looks back for a point to merge it with.
const WELD_X_WINDOW: u64 = 0x3F84_7AE1_4000_0000;
/// The tolerance block's `+8` (`[0xB5A208]`, 4e-6): `0x938D10`'s collinearity bound and `0x938140`'s
/// smallest length.
const TOL_8: u32 = 0x3686_37BD;
/// The tolerance block's `+0xC` (`[0xBEAB0C]`, 1e-6): the tie bound of `0x93DB00`, `0x93DCA0`, `0x939B10`.
const TOL_C: u32 = 0x3586_37BD;
/// The tolerance block's `+0x20` (`[0xB5A204]`, 1e-8): the merge's wrap tolerance (`0x93E5E1`).
const TOL_20: u32 = 0x322B_CC77;
/// The tolerance block's `+0x30` (`[0xB5A20C]`, 2e-5): `0x938140`'s key bound.
const TOL_30: u32 = 0x37A7_C5AC;
/// `dword [0xBEAB0C]` (1e-6), read as a constant by `0x937E60`, `0x938140` and the merge.
const EPS: u32 = 0x3586_37BD;
/// `dword [0xBEAAC0]` (2^-23): `0x937E60`'s bound for a perpendicular too short.
const EPS_PERP: u32 = 0x3400_0000;
/// `qword [0xB5AA08]` (1e-7): `0x939220`'s and `0x938140`'s bound.
const H7: u64 = 0x3E7A_D7F2_A000_0000;
/// `dword [0xB5AA04]` = 4.0: the key of a candidate on the wrap edge's own line (`0x93E32F`, `0x938435`).
const KEY_FOUR: u32 = 0x4080_0000;
/// `dword [0xB5AA00]` = -1e-6.
const NEG_EPS: u32 = 0xB586_37BD;
/// `qword [0xB5A9F8]` (-0.999999).
const NEAR_NEG_ONE: u64 = 0xBFEF_FFFD_E721_0C00;
/// `dword [0xB5A9F0]` = 8.0.
const KEY_EIGHT: u32 = 0x4100_0000;
/// The hull builder's edge array: an hkArray with 0x80 inline 8-byte edges (`0x940539`, `0x80000080`).
const HULL_INLINE: usize = 0x80;
/// `dword [0xB59528]` = 2.0: the mark `0x93D2B0` puts in the w lane of the hull's vertices.
const HULL_MARK: u32 = 0x4000_0000;
/// The tolerance block's `+0x10` (`[0xB59D30]`, 1e-5): the planes' weld tolerance (`0x93CAC2`,
/// `0x93D280`).
const TOL_10: u32 = 0x3727_C5AC;
/// The tolerance block's `+0x14` (`[0xB58A24]`, 0.05): how far outside a plane the validity test lets a
/// point lie (`0x9432A7`).
const TOL_14: u32 = 0x3D4C_CCCD;
/// The tolerance block's `+0x18` (`[0xBEAB0C]`, 1e-6): `0x93C0B0`'s bound for two faces whose planes
/// cancel (`0x93C63A`).
const TOL_18: u32 = 0x3586_37BD;

/// The members of the tolerance block that `0x93F7C0` changes between its runs of `0x93F630` and `0x943290`.
/// The others are the constants above.
#[derive(Clone, Copy)]
struct Block {
    /// Byte 0: `0x93B890` runs ([`simplify`]).
    simplify: bool,
    /// Byte 1: the vertices are moved into a unit box for the hull and the validity test ([`normalize`], [`restore`]).
    normalize: bool,
    /// `+8`.
    t8: f32,
    /// `+0x30`.
    t30: f32,
}

/// The block as `0x93F7C0` builds it (`0x93F7D0`–`0x93F85E`). The one `0x906AD0` builds for `0x93D620` holds the
/// same `+8`.
const BLOCK: Block = Block { simplify: false, normalize: false, t8: f32::from_bits(TOL_8), t30: f32::from_bits(TOL_30) };

/// The block of the first retry: bytes 0 and 1 set (`0x93FAD4`, `0x93FAEB`).
const BLOCK_RETRY: Block = Block { simplify: true, normalize: true, ..BLOCK };

/// The block of the second retry: `+8` = f32 `[0xB5AA18]` (2e-7, `0x93FB16`–`0x93FB1D`).
const BLOCK_RETRY_2: Block = Block { t8: f32::from_bits(0x3456_BF95), ..BLOCK_RETRY };

/// The block of the third retry: `+0x30` = f32 `[0xBEAB0C]` (1e-6, `0x93FB4F`–`0x93FB56`), `+8` as the second left it.
const BLOCK_RETRY_3: Block = Block { t30: f32::from_bits(0x3586_37BD), ..BLOCK_RETRY_2 };

/// `0x938810(&vertices, out)`: the box of the vertices, min and max (x, y and z; both w lanes are the first
/// vertex's). Every vertex in turn, the first again: a min lane takes p's unless p's is above it (`fcom`,
/// `test ah, 0x41`, `0x93887A`), a max lane takes p's unless p's is below it (`test ah, 5`, `jp`, `0x9388AB`).
/// Each value passes through `fld`/`fstp`. No vertex leaves `out` unwritten (`0x938819`): `None`.
fn bounds(v: &[[f32; 4]]) -> Option<([f32; 4], [f32; 4])> {
    let first = v.first()?;
    let mut min: [f32; 4] = core::array::from_fn(|k| st(ld(first[k])));
    let mut max = min;
    for p in v {
        for k in 0..3 {
            let (lo, hi, q) = (st(ld(min[k])), st(ld(max[k])), st(ld(p[k])));
            min[k] = if compare(ld(q), ld(lo)).any(0x41) { q } else { lo };
            max[k] = if compare(ld(q), ld(hi)).even(0x5) { q } else { hi };
        }
    }
    Some((min, max))
}

/// The point `p` scaled by the diagonal `s` as `0x9389C0` and `0x938BE0` do it: a matrix with `p` as its first
/// column times the diagonal matrix of `s` (`0x8946F0`, [`multiply_in_place`]); the first column of the product.
fn scale_point(p: [f32; 3], s: [f32; 3]) -> [f32; 3] {
    let mut point = [[p[0], 0.0, 0.0, 0.0], [p[1], 0.0, 0.0, 0.0], [p[2], 0.0, 0.0, 0.0]];
    let scale = [[s[0], 0.0, 0.0, 0.0], [0.0, s[1], 0.0, 0.0], [0.0, 0.0, s[2], 0.0]];
    multiply_in_place(&mut point, &scale);
    [st(ld(point[0][0])), st(ld(point[1][0])), st(ld(point[2][0]))]
}

/// `0x9389C0(&vertices, &extent, &centre)`: each vertex moved by the centre of the vertices' box ([`bounds`]) and
/// divided by the box's extent, w 0. Returns (extent, centre), all four lanes: centre = (min + max)·0.5 (the sum
/// stored as a float first, `0x9389F6`–`0x938A57`), extent = max − min (`0x938A57`–`0x938A73`). An axis whose extent
/// is not above 2^-23 (`[0xBEAAC0]`) is not divided (`0x938A76`–`0x938AB9`).
///
/// The frame's `sub esp` is the SecuROM jump `0x9389C6` → `[0x2455390]`, whose body no memory dump holds; the code
/// after it is in the file. The vectors run it with the jump replaced by `sub esp, 0x94`.
fn normalize(v: &mut [[f32; 4]]) -> Result<([f32; 4], [f32; 4]), String> {
    let (min, max) = bounds(v).ok_or_else(|| path(0x938819))?;
    let center: [f32; 4] = core::array::from_fn(|k| st(fmul(ld(st(fadd(ld(min[k]), ld(max[k])))), 0.5)));
    let extent: [f32; 4] = core::array::from_fn(|k| st(fsub(ld(max[k]), ld(min[k]))));
    let eps = ld(fb(EPS_PERP));
    let factor: [f32; 3] = core::array::from_fn(|k| if compare(eps, ld(extent[k])).even(0x5) { 1.0 } else { st(fdiv(1.0, ld(extent[k]))) });
    for p in v.iter_mut() {
        let d = diff3(p, &center);
        let q = scale_point(d, factor);
        *p = [q[0], q[1], q[2], 0.0];
    }
    Ok((extent, center))
}

/// `0x938BE0(&vertices, &extent, &centre)`, the inverse of [`normalize`]: each vertex times the extent's diagonal
/// ([`scale_point`], `0x938C96`), w 0, then the centre added to all four lanes (`0x938CCA`–`0x938CEE`).
fn restore(v: &mut [[f32; 4]], extent: [f32; 4], center: [f32; 4]) {
    let s = [st(ld(extent[0])), st(ld(extent[1])), st(ld(extent[2]))];
    for p in v.iter_mut() {
        let q = scale_point([st(ld(p[0])), st(ld(p[1])), st(ld(p[2]))], s);
        let q = [q[0], q[1], q[2], 0.0];
        *p = core::array::from_fn(|k| st(fadd(ld(q[k]), ld(center[k]))));
    }
}

/// `0x93B890(&hull, lo, hi, block, &out)`: marks with w = 1 the vertices of lo..=hi that the hull can do without,
/// and answers whether it marked any (the out byte). With the block's byte 0 clear it does nothing (`0x93B8A4`).
///
/// 1. Per edge pair not yet visited (`0x93B8F1`–`0x93BC5B`), ends a and b (different, both with w 0): of the
///    vertices k of lo..=hi with w 0 on the line through them (|(k − a) × (b − a)|² below block `+8`,
///    `0x93BAB7`), a k behind the current lower end (its dot with b − a below 1e-6, then below the lowest dot) is
///    the new lower end, a k beyond the current upper end (its dot above |b − a|², then above the highest) the new
///    upper end, and every other k, and each end so replaced, goes on a list. The listed vertices that are neither
///    end in the end are marked (`0x93BBDD`–`0x93BC0E`).
/// 2. Every flag word zeroed. With more than three vertices (hi − lo above 2) and more than two edges
///    (`0x93BC78`–`0x93BC8F`), per vertex i of lo..=hi with w 0: the faces around it, one per edge leaving i
///    (walking e → twin(next(e)) from that edge's twin, `0x93BCFE`–`0x93BED5`), each the unit cross product of
///    (v(e) − v(next e)) and (v(next next e) − v(next e)). When their sum's squared length is above block `+0xC`
///    and no face's dot with the unit sum is below 1 − `+0xC`, i is inside a flat patch: marked
///    (`0x93BEF6`–`0x93C03A`).
fn simplify(verts: &mut [[f32; 4]], edges: &mut [Edge], lo: i32, hi: i32, blk: Block) -> Result<bool, String> {
    let mut out = false;
    if !blk.simplify {
        return Ok(out);
    }
    for e in edges.iter_mut() {
        e.flags = 0;
    }
    let is_zero = |w: f32| !compare(0.0, ld(w)).even(0x44);
    for i in 0..edges.len() {
        if edges[i].flags == 1 {
            continue;
        }
        let t = edges[i].twin as usize;
        edges[i].flags = 1;
        edges[t].flags = 1;
        let (a, b) = (edges[i].v as usize, edges[t].v as usize);
        let (va, vb) = (verts[a], verts[b]);
        let d = diff3(&vb, &va);
        let mut f = Fpu::new();
        f.sumsq(d[0], d[1], d[2]);
        let mut far_dot = f.fstp();
        let mut near_dot = fb(EPS);
        let (mut near, mut far) = (a, b);
        let mut list = Vec::new();
        if a != b && is_zero(va[3]) && is_zero(vb[3]) {
            for k in lo..=hi {
                let k = k as usize;
                if k == a || k == b || !is_zero(verts[k][3]) {
                    continue;
                }
                let p = diff3(&verts[k], &va);
                let (px, py, pz) = (ld(p[0]), ld(p[1]), ld(p[2]));
                let (dx, dy, dz) = (ld(d[0]), ld(d[1]), ld(d[2]));
                let dot = st(fadd(fadd(fmul(px, dx), fmul(py, dy)), fmul(pz, dz)));
                let cx = st(fsub(fmul(pz, dy), fmul(py, dz)));
                let cy = st(fsub(fmul(dz, px), fmul(pz, dx)));
                let cz = st(fsub(fmul(py, dx), fmul(px, dy)));
                let mut f = Fpu::new();
                f.sumsq(cx, cy, cz);
                let cross = f.fstp();
                if compare(ld(blk.t8), ld(cross)).any(0x41) {
                    continue;
                }
                if !compare(ld(near_dot), ld(dot)).any(0x41) {
                    list.push(near);
                    near_dot = dot;
                    near = k;
                } else if !compare(ld(far_dot), ld(dot)).even(0x5) {
                    list.push(far);
                    far_dot = dot;
                    far = k;
                } else {
                    list.push(k);
                }
            }
        }
        for k in list {
            if k != near && k != far {
                verts[k][3] = 1.0;
                out = true;
            }
        }
    }
    for e in edges.iter_mut() {
        e.flags = 0;
    }
    if hi - lo <= 2 || edges.len() <= 2 {
        return Ok(out);
    }
    let unit = |f: &mut Fpu| -> Result<f32, String> {
        // the squared length on the stack: 0 for a zero one, else 1 / fsqrt as floats
        let len2 = f.fstp();
        if compare(ld(len2), 0.0).0 == 0x40 {
            return Ok(0.0);
        }
        f.fld(len2);
        f.cisqrt()?;
        let root = f.fstp();
        Ok(st(fdiv(1.0, ld(root))))
    };
    let tol = ld(fb(TOL_C));
    for i in lo..=hi {
        if !is_zero(verts[i as usize][3]) {
            continue;
        }
        let mut faces: Vec<[f32; 4]> = Vec::new();
        for j in 0..edges.len() {
            if edges[j].flags == 1 || i32::from(edges[j].v) != i {
                continue;
            }
            edges[j].flags = 1;
            let start = edges[j].twin as usize;
            let mut cur = start;
            loop {
                let n = edges[cur].next as usize;
                edges[n].flags = 1;
                let p0 = verts[edges[n].v as usize];
                let u = diff3(&verts[edges[cur].v as usize], &p0);
                let w = diff3(&verts[edges[edges[n].next as usize].v as usize], &p0);
                let (ux, uy, uz) = (ld(u[0]), ld(u[1]), ld(u[2]));
                let (wx, wy, wz) = (ld(w[0]), ld(w[1]), ld(w[2]));
                let nx = st(fsub(fmul(wz, uy), fmul(wy, uz)));
                let ny = st(fsub(fmul(uz, wx), fmul(wz, ux)));
                let nz = st(fsub(fmul(ux, wy), fmul(wx, uy)));
                let mut f = Fpu::new();
                f.sumsq(nx, ny, nz);
                let inv = unit(&mut f)?;
                let k = ld(inv);
                // +0xC: inv · qword [0xBEA968] (0.0)
                faces.push([st(fmul(ld(nx), k)), st(fmul(ld(ny), k)), st(fmul(ld(nz), k)), st(fmul(k, 0.0))]);
                cur = edges[n].twin as usize;
                if cur == start {
                    break;
                }
            }
        }
        if faces.is_empty() {
            continue;
        }
        let mut sum = [0.0f32; 3];
        for n in &faces {
            sum = core::array::from_fn(|k| st(fadd(ld(n[k]), ld(sum[k]))));
        }
        let mut f = Fpu::new();
        f.sumsq(sum[0], sum[1], sum[2]);
        let len2 = f.fst();
        if compare(tol, ld(len2)).even(0x5) {
            continue;
        }
        let inv = ld(unit(&mut f)?);
        let axis: [f32; 3] = core::array::from_fn(|k| st(fmul(inv, ld(sum[k]))));
        let least = st(fsub(1.0, tol));
        let flat = faces.iter().all(|n| {
            let dot = st(fadd(fadd(fmul(ld(n[0]), ld(axis[0])), fmul(ld(n[1]), ld(axis[1]))), fmul(ld(axis[2]), ld(n[2]))));
            compare(ld(dot), ld(least)).even(0x5)
        });
        if flat {
            verts[i as usize][3] = 1.0;
            out = true;
        }
    }
    Ok(out)
}

/// `0x938740(&out, a, b)`, the quicksort's comparator here (pushed at `0x93F6BE` and `0x93F8CA`): a.x < b.x,
/// or x equal (`fucompp`, an unordered pair is not equal) and a.y < b.y, or x and y equal and a.z < b.z
/// (`fcompp` on the floats, a NaN compares false).
fn less_xyz(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[0] < b[0] || (a[0] == b[0] && (a[1] < b[1] || (a[1] == b[1] && a[2] < b[2])))
}

/// The x87 sum the weld's distance takes (`0x9394CB`–`0x9394E7`): (y·y + x·x) + z·z of the differences,
/// stored as a float.
fn dist2(e: &[f32; 4], p: &[f32; 4]) -> f32 {
    let d = [st(ld(e[0]) - ld(p[0])), st(ld(e[1]) - ld(p[1])), st(ld(e[2]) - ld(p[2]))];
    st((ld(d[1]) * ld(d[1]) + ld(d[0]) * ld(d[0])) + ld(d[2]) * ld(d[2]))
}

/// `0x939460(tolerance, &array, &count)`: the x-sorted points welded in place. In order, each point is
/// compared with the points already kept, from the last kept backward while that one's x is not below
/// the point's x − [`WELD_X_WINDOW`] (the difference held on the x87 stack, `0x9394A0`–`0x9394AD`).
/// - No kept point within the tolerance (squared distance not below it, `0x9394EF`–`0x9394F6`): the point
///   is kept (`0x939501`–`0x939522`, all four lanes).
/// - A kept point e within it (`0x93952A`): the point is dropped, and so is every point after it, in
///   order, whose squared distance to e is below the tolerance; the first that is not ends the run
///   (`0x93953B`–`0x9396EA`, four at a time, then one at a time).
///
/// The array's count becomes the kept number (`0x939703`–`0x939733`).
fn weld(tolerance: f32, v: &mut Vec<[f32; 4]>) {
    let window = f64::from_bits(WELD_X_WINDOW);
    let tol = ld(tolerance);
    let mut kept = 0usize;
    let mut i = 0usize;
    while i < v.len() {
        let p = v[i];
        let low = ld(p[0]) - window;
        let mut matched = None;
        let mut k = kept;
        while k > 0 {
            let e = v[k - 1];
            if ld(e[0]) < low {
                break;
            }
            if ld(dist2(&e, &p)) < tol {
                matched = Some(e);
                break;
            }
            k -= 1;
        }
        match matched {
            None => {
                v[kept] = p;
                kept += 1;
            }
            Some(e) => {
                while i + 1 < v.len() && ld(dist2(&e, &v[i + 1])) < tol {
                    i += 1;
                }
            }
        }
        i += 1;
    }
    v.truncate(kept);
}

/// One sort and weld of `0x93F7C0` / `0x93F630`: the quicksort `0x936AF0` with [`less_xyz`] when there are
/// two or more points, then [`weld`].
fn sort_and_weld(v: &mut Vec<[f32; 4]>, tolerance: f32) {
    if v.len() > 1 {
        let hi = v.len() as i32 - 1;
        hoare_quicksort(v, &less_xyz, 0, hi);
    }
    weld(tolerance, v);
}

/// `0x93F7C0`'s own copy of the points (`[esp+0x60]`, `0x93F832`–`0x93F8BF`), sorted and welded
/// (`0x93F8C5`–`0x93F8F3`). The validity test `0x943290` gets this array (`0x93F939`–`0x93F955`).
fn sorted_points(points: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let mut v = points.to_vec();
    sort_and_weld(&mut v, fb(WELD_TOLERANCE));
    v
}

/// The vertices the hull builder gets at its first pass from [`sorted_points`].
#[cfg(test)]
fn welded_points(points: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let (_, _, mut passes) = geometry_hull(&sorted_points(points), BLOCK).expect("a hull");
    passes.swap_remove(0).0
}

/// The error for a path of createConvexGeometry no car input takes (see the module doc): `addr` is the
/// first instruction of an arm no input runs, or the conditional jump whose other direction no input takes.
fn path(addr: u32) -> String {
    format!("createConvexGeometry 0x906AD0: the path at {addr:#X} is not ported (no car's points take it)")
}

fn fb(bits: u32) -> f32 {
    f32::from_bits(bits)
}

// ---------------------------------------------------------------------------------------------------------
// The x87 stack
// ---------------------------------------------------------------------------------------------------------

/// The status word's condition bits as `fnstsw ax` leaves them in ah: C0 `0x01`, C2 `0x04`, C3 `0x40`.
#[derive(Clone, Copy)]
pub(super) struct Sw(u8);

impl Sw {
    /// `test ah, m` then `jne`.
    pub(super) fn any(self, m: u8) -> bool {
        self.0 & m != 0
    }
    /// `test ah, m` then `jp`: an even number of the masked bits set.
    pub(super) fn even(self, m: u8) -> bool {
        (self.0 & m).count_ones().is_multiple_of(2)
    }
}

/// `fcom`/`fucom` of st(0) against `b`.
fn compare(a: f64, b: f64) -> Sw {
    if a.is_nan() || b.is_nan() {
        Sw(0x45)
    } else if a > b {
        Sw(0)
    } else if a < b {
        Sw(0x01)
    } else {
        Sw(0x40)
    }
}

/// The x87 register stack at 53-bit precision (the main thread's control word `0x27F`): `st[len − 1]` is
/// st(0). Each method is the instruction it is named after; a `dword` memory operand is an `f32`, a `qword`
/// one an `f64`.
pub(super) struct Fpu {
    st: Vec<f64>,
}

impl Fpu {
    pub(super) fn new() -> Fpu {
        Fpu { st: Vec::with_capacity(8) }
    }
    fn at(&self, i: usize) -> usize {
        self.st.len() - 1 - i
    }
    /// st(i), as `fst qword` stores it.
    pub(super) fn g(&self, i: usize) -> f64 {
        self.st[self.at(i)]
    }
    fn s(&mut self, i: usize, v: f64) {
        let k = self.at(i);
        self.st[k] = v;
    }
    fn push(&mut self, v: f64) {
        assert!(self.st.len() < 8, "x87 stack overflow");
        self.st.push(v);
    }
    /// `fstp qword`.
    pub(super) fn pop(&mut self) -> f64 {
        self.st.pop().expect("x87 stack underflow")
    }
    pub(super) fn fld(&mut self, m: f32) {
        self.push(ld(m));
    }
    pub(super) fn fldq(&mut self, m: f64) {
        self.push(m);
    }
    pub(super) fn fldz(&mut self) {
        self.push(0.0);
    }
    pub(super) fn fld1(&mut self) {
        self.push(1.0);
    }
    pub(super) fn fld_st(&mut self, i: usize) {
        let v = self.g(i);
        self.push(v);
    }
    /// `fst dword`.
    pub(super) fn fst(&self) -> f32 {
        st(self.g(0))
    }
    /// `fstp dword`.
    pub(super) fn fstp(&mut self) -> f32 {
        st(self.pop())
    }
    /// `fstp st(i)`.
    pub(super) fn fstp_st(&mut self, i: usize) {
        let v = self.g(0);
        self.s(i, v);
        self.pop();
    }
    pub(super) fn fxch(&mut self, i: usize) {
        let (a, b) = (self.at(0), self.at(i));
        self.st.swap(a, b);
    }
    pub(super) fn fabs(&mut self) {
        let v = self.g(0).abs();
        self.s(0, v);
    }
    pub(super) fn fchs(&mut self) {
        let v = -self.g(0);
        self.s(0, v);
    }
    fn op0(&mut self, v: f64) {
        self.s(0, v);
    }
    /// `fadd m`: st0 + m.
    pub(super) fn fadd(&mut self, m: f32) {
        self.op0(fadd(self.g(0), ld(m)));
    }
    /// `fsub m`: st0 − m.
    pub(super) fn fsub(&mut self, m: f32) {
        self.op0(fsub(self.g(0), ld(m)));
    }
    pub(super) fn fsubq(&mut self, m: f64) {
        self.op0(fsub(self.g(0), m));
    }
    /// `fsubr qword m`: m − st0.
    pub(super) fn fsubrq(&mut self, m: f64) {
        self.op0(fsub(m, self.g(0)));
    }
    /// `fmul m`.
    pub(super) fn fmul(&mut self, m: f32) {
        self.op0(fmul(self.g(0), ld(m)));
    }
    pub(super) fn fmulq(&mut self, m: f64) {
        self.op0(fmul(self.g(0), m));
    }
    /// `fadd st, st(i)`.
    pub(super) fn fadd_st(&mut self, i: usize) {
        self.op0(fadd(self.g(0), self.g(i)));
    }
    pub(super) fn faddq(&mut self, m: f64) {
        self.op0(fadd(self.g(0), m));
    }
    /// `fmul st, st(i)`.
    pub(super) fn fmul_st(&mut self, i: usize) {
        self.op0(fmul(self.g(0), self.g(i)));
    }
    /// `fmul st(i), st`.
    pub(super) fn fmul_to(&mut self, i: usize) {
        let v = fmul(self.g(i), self.g(0));
        self.s(i, v);
    }
    /// `fdiv st, st(i)`: st0 / st(i).
    pub(super) fn fdiv_st(&mut self, i: usize) {
        self.op0(fdiv(self.g(0), self.g(i)));
    }
    /// `fsub st, st(i)`: st0 − st(i).
    pub(super) fn fsub_st(&mut self, i: usize) {
        self.op0(fsub(self.g(0), self.g(i)));
    }
    /// `fsubr st, st(i)`: st(i) − st0.
    pub(super) fn fsubr_st(&mut self, i: usize) {
        self.op0(fsub(self.g(i), self.g(0)));
    }
    /// `fsub st(i), st`: st(i) − st0.
    pub(super) fn fsub_to(&mut self, i: usize) {
        let v = fsub(self.g(i), self.g(0));
        self.s(i, v);
    }
    pub(super) fn faddp(&mut self, i: usize) {
        let v = fadd(self.g(i), self.g(0));
        self.s(i, v);
        self.pop();
    }
    pub(super) fn fmulp(&mut self, i: usize) {
        let v = fmul(self.g(i), self.g(0));
        self.s(i, v);
        self.pop();
    }
    /// `fsubp st(i), st`: st(i) − st0.
    pub(super) fn fsubp(&mut self, i: usize) {
        let v = fsub(self.g(i), self.g(0));
        self.s(i, v);
        self.pop();
    }
    /// `fsubrp st(i), st`: st0 − st(i).
    pub(super) fn fsubrp(&mut self, i: usize) {
        let v = fsub(self.g(0), self.g(i));
        self.s(i, v);
        self.pop();
    }
    /// `fdivp st(i), st`: st(i) / st0.
    pub(super) fn fdivp(&mut self, i: usize) {
        let v = fdiv(self.g(i), self.g(0));
        self.s(i, v);
        self.pop();
    }
    /// `fdivrp st(i), st`: st0 / st(i).
    pub(super) fn fdivrp(&mut self, i: usize) {
        let v = fdiv(self.g(0), self.g(i));
        self.s(i, v);
        self.pop();
    }
    pub(super) fn fcom(&self, m: f32) -> Sw {
        compare(self.g(0), ld(m))
    }
    pub(super) fn fcomp(&mut self, m: f32) -> Sw {
        let s = self.fcom(m);
        self.pop();
        s
    }
    pub(super) fn fcomq(&self, m: f64) -> Sw {
        compare(self.g(0), m)
    }
    /// `fcom st(i)` / `fucom st(i)`.
    pub(super) fn fcom_st(&self, i: usize) -> Sw {
        compare(self.g(0), self.g(i))
    }
    pub(super) fn fcomp_st(&mut self, i: usize) -> Sw {
        let s = self.fcom_st(i);
        self.pop();
        s
    }
    pub(super) fn fcompp(&mut self) -> Sw {
        let s = self.fcom_st(1);
        self.pop();
        self.pop();
        s
    }
    /// `call _CIsqrt` (`0x9EE730` → MSVCR80 `0x6CD548B0`): `fsqrt` of st0 at 53 bits; a negative argument
    /// takes MSVCR80's other path (`0x6CD548EA`), not ported.
    pub(super) fn cisqrt(&mut self) -> Result<(), String> {
        let x = self.g(0);
        if x.is_sign_negative() {
            return Err(path(0x6CD5_490B));
        }
        self.op0(nan(x.sqrt(), x, x));
        Ok(())
    }
    /// `fld a; fld b; fld c; fld st(1); fmulp st(2),st; fld st(2); fmulp st(3),st; fxch st(1);
    /// faddp st(2),st; fmul st(0),st; faddp st(1),st`: (a·a + b·b) + c·c on the stack.
    fn sumsq(&mut self, a: f32, b: f32, c: f32) {
        self.fld(a);
        self.fld(b);
        self.fld(c);
        self.fld_st(1);
        self.fmulp(2);
        self.fld_st(2);
        self.fmulp(3);
        self.fxch(1);
        self.faddp(2);
        self.fmul_st(0);
        self.faddp(1);
    }
}

/// A difference of two points stored per lane (`fld a; fsub b; fstp dword`).
fn diff3(a: &[f32; 4], b: &[f32; 4]) -> [f32; 3] {
    [st(fsub(ld(a[0]), ld(b[0]))), st(fsub(ld(a[1]), ld(b[1]))), st(fsub(ld(a[2]), ld(b[2])))]
}

// ---------------------------------------------------------------------------------------------------------
// The hull builder 0x93F190
// ---------------------------------------------------------------------------------------------------------

/// A half-edge of the hull builder (8 bytes; `0x93FF90`): `+0` the vertex it leaves, `+2` its twin, `+4`
/// the next edge of its face, `+6` a flag word the merge uses.
///
/// The flag word of the two edges `0x93FF90` makes and of the edges `0x93D6A0` adds is never written (stack
/// `[esp+6]`/`[esp+0xE]` of `0x93FF90`; the bridge edges `0x93D930`–`0x93DA36`). No read comes before a
/// write: the only readers are `0x93DF70` and what runs after it in the same merge (`0x93DDF0`, `0x93D460`
/// through `0x93D6A0`), and `0x93DF70` first zeroes the word on every edge of the hull it reads
/// (`0x93DF90`–`0x93DF9E`). The port holds 0 there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Edge {
    v: u16,
    twin: u16,
    next: u16,
    flags: u16,
}

/// A push onto an hkArray of inline capacity `cap`, whose growth arm at `grow` no car input takes.
fn push_capped<T>(v: &mut Vec<T>, item: T, cap: usize, grow: u32) -> Result<(), String> {
    if v.len() >= cap {
        return Err(path(grow));
    }
    v.push(item);
    Ok(())
}

/// `0x93FF90(a, b)` (ecx = the hull; SecuROM gadget `0x4FB23E` reads a's low word into dx and returns to
/// `0x93FF98`): the hull of two points, the edge a → b (twin 1, next 1) and b → a (twin 0, next 0).
fn base_hull(a: u16, b: u16) -> Vec<Edge> {
    vec![Edge { v: a, twin: 1, next: 1, flags: 0 }, Edge { v: b, twin: 0, next: 0, flags: 0 }]
}

/// `0x93F190(block, &vertices, lo, hi, hull)`: the hull of the vertices lo..=hi whose w is 0 (`fcom` with
/// `fldz`, `0x93F1E0`–`0x93F26F`).
/// - Up to three such points (`0x93F271`): their indices in order (`0x93F548`–`0x93F5A4`, an inline list
///   of three): none leaves the hull empty, one is a single edge (`0x93FF30`), two make [`base_hull`]
///   (`0x93F5D3`), three [`three_point_hull`].
/// - More: the halves lo..=mid and mid+1..=hi, mid = (lo + hi) / 2 (`cdq; sub; sar`, `0x93F283`–`0x93F292`).
///   Each is built into a fresh hull (`0x940520`) and followed by [`simplify`] over its own range, again while
///   that marks a vertex (`0x93F2D0`–`0x93F365`). Then [`simplify`] on each half over lo..=hi; when either
///   marks, both halves are built again (`0x93F367`–`0x93F3C3`). Then a half that is empty gives the other's
///   edges, and two that are not are merged ([`merge`], `0x93F496`); an empty result is the left half's
///   edges (`0x93F49E`–`0x93F4AF`).
fn build(verts: &mut [[f32; 4]], lo: i32, hi: i32, blk: Block, trace: &mut Trace) -> Result<Vec<Edge>, String> {
    let zero: Vec<u16> = (lo..=hi).filter(|&i| compare(0.0, ld(verts[i as usize][3])).0 == 0x40).map(|i| i as u16).collect();
    let out = if zero.len() > 3 {
        let mid = (lo + hi) / 2;
        let half = |verts: &mut [[f32; 4]], trace: &mut Trace, from: i32, to: i32| -> Result<Vec<Edge>, String> {
            loop {
                let mut h = build(verts, from, to, blk, trace)?;
                if !simplify(verts, &mut h, from, to, blk)? {
                    return Ok(h);
                }
            }
        };
        let (left, right) = loop {
            let mut left = half(verts, trace, lo, mid)?;
            let mut right = half(verts, trace, mid + 1, hi)?;
            let a = simplify(verts, &mut left, lo, hi, blk)?;
            let b = simplify(verts, &mut right, lo, hi, blk)?;
            if !(a || b) {
                break (left, right);
            }
        };
        let out = if left.is_empty() {
            right
        } else if right.is_empty() {
            left.clone()
        } else {
            trace.keys.push(Vec::new());
            merge(verts, &left, &right, blk, trace.keys.last_mut().expect("this merge's steps"))?
        };
        if out.is_empty() {
            left
        } else {
            out
        }
    } else {
        match zero.len() {
            0 => Vec::new(),
            1 => vec![Edge { v: zero[0], twin: 0, next: 0, flags: 0 }],
            2 => base_hull(zero[0], zero[1]),
            _ => three_point_hull(verts, zero[0], zero[1], zero[2]),
        }
    };
    trace.builds.push((lo, hi, out.clone()));
    Ok(out)
}

/// `0x940030(a, b, c)` (ecx = the hull): the hull of three points. When the unit edges a→b and b→c differ by a
/// squared length below [`TOL_C`] (`0x9402B1`) the points are taken as a line: the two-point hull of the longest of
/// a→b, b→c, c→a (squared over four lanes; none when no length equals the longest, `0x940357`). Otherwise the
/// triangle's six edges (`0x940375`–`0x940506`).
fn three_point_hull(verts: &[[f32; 4]], a: u16, b: u16, c: u16) -> Vec<Edge> {
    let [pa, pb, pc] = [a, b, c].map(|i| verts[i as usize]);
    let d = |p: [f32; 4], q: [f32; 4]| [0, 1, 2, 3].map(|k| st(fsub(ld(p[k]), ld(q[k]))));
    let sq = |v: f32| fmul(ld(v), ld(v));
    let len3 = |v: [f32; 4]| fadd(fadd(sq(v[0]), sq(v[1])), sq(v[2]));
    let len4 = |v: [f32; 4]| st(fadd(sq(v[3]), len3(v)));
    let unit = |v: [f32; 4]| {
        let n = st(len3(v));
        let inv = if n == 0.0 { 0.0 } else { st(fdiv(1.0, ld(st(fsqrt(n))))) };
        [0, 1, 2].map(|k| st(fmul(ld(inv), ld(v[k]))))
    };
    let (d1, d2, d3) = (d(pb, pa), d(pc, pb), d(pa, pc));
    let (u1, u2) = (unit(d1), unit(d2));
    let diff = [0, 1, 2].map(|k| st(fsub(ld(u2[k]), ld(u1[k]))));
    let q = st(fadd(fadd(sq(diff[0]), sq(diff[1])), sq(diff[2])));
    if q < fb(TOL_C) {
        let (l1, l2, l3) = (len4(d1), len4(d2), len4(d3));
        let m = if l3 < l2 { l2 } else { l3 };
        let m = if m < l1 { l1 } else { m };
        return if m == l1 {
            base_hull(a, b)
        } else if m == l2 {
            base_hull(b, c)
        } else if m == l3 {
            base_hull(c, a)
        } else {
            Vec::new()
        };
    }
    let e = |v: u16, twin: u16, next: u16| Edge { v, twin, next, flags: 0 };
    vec![e(a, 1, 2), e(b, 0, 5), e(b, 3, 4), e(c, 2, 1), e(c, 5, 0), e(a, 4, 3)]
}

/// One wrap entry's work in a merge: the face normal and both sides' candidates as [`advance`] gets them.
type StepTrace = ([f32; 4], Vec<Cand>, Vec<Cand>);

/// What the hull builder's first pass did: every [`build`] call's (lo, hi, hull) in return order, and per
/// [`merge`] each wrap entry's [`StepTrace`] in order (the gate compares both with the exe's).
#[derive(Default)]
struct Trace {
    builds: Vec<(i32, i32, Vec<Edge>)>,
    keys: Vec<Vec<StepTrace>>,
}

// ---------------------------------------------------------------------------------------------------------
// The merge 0x93E560 and its callees
// ---------------------------------------------------------------------------------------------------------

/// Which of the merge's two hulls an edge index belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    L,
    R,
}

/// A wrap entry (20 bytes; `0x939220`, `0x939ED0`): `+0` the left hull's edge, `+4` the right hull's, `+8`
/// the entry of the previous wrap step it came from, `+0xC` a vertex index (-1 at the start), `+0x10` the
/// angle sum.
#[derive(Clone, Copy, Debug)]
struct Wrap {
    l: usize,
    r: usize,
    parent: Option<(usize, usize)>,
    key: u32,
    angle: f32,
}

/// A candidate of `0x93E2F0` (8 bytes): an edge (of the hull `side`) and its key.
#[derive(Clone, Copy, Debug)]
struct Cand {
    side: Side,
    e: usize,
    key: f32,
}

/// `0x9387B0(&out, a, b)`: a.key < b.key (`fcompp`, `test ah, 0x41`; a NaN compares false).
fn less_key(a: &Cand, b: &Cand) -> bool {
    ld(a.key) < ld(b.key)
}

/// The quicksort `0x93FD80(items, 0, n − 1, 0x9387B0)` when there are two or more items.
fn sort_cands(c: &mut [Cand]) {
    if c.len() > 1 {
        let hi = c.len() as i32 - 1;
        hoare_quicksort(c, &less_key, 0, hi);
    }
}

/// `0x937E10(x, y)` (cdecl, st0): the planar hull builder's pseudo-angle of a direction whose cosine-like
/// part is `x` and sine-like part is `y`. An `x` below 0 answers 2.0 − `y` (`[0xBEAB60]`, `0x937E1D`–`0x937E29`);
/// otherwise (`x` zero, above zero or NaN, `0x937E32`) a `y` above 0 answers `y` and any other `y` (zero, below
/// zero, NaN) answers 4.0 − `y` (`[0xB57FD0]`, `0x937E41`). The answer is stored as an f32 (`0x937E29`,
/// `0x937E47`).
#[doc(hidden)]
pub fn pseudo_angle(x: f32, y: f32) -> f32 {
    let mut f = Fpu::new();
    f.fldz();
    if f.fcom(x).any(0x41) {
        f.fld(y);
        let above = !f.fcom_st(1).any(0x41);
        f.fstp_st(1);
        if !above {
            f.fsubrq(4.0);
        }
    } else {
        f.pop();
        f.fld(y);
        f.fsubrq(2.0);
    }
    let r = f.fstp();
    f.fld(r);
    f.fstp()
}

/// `0x937E60(a, b, &out)`: a unit vector perpendicular to a − b, in the plane of a − b and the y axis
/// (w 0).
fn perpendicular(a: &[f32; 4], b: &[f32; 4]) -> Result<[f32; 4], String> {
    let mut f = Fpu::new();
    let mut out = [0f32; 4];
    f.fld(a[0]);
    f.fsub(b[0]);
    let t = f.fstp();
    f.fld(t);
    let x = f.fst();
    f.fld(a[1]);
    f.fsub(b[1]);
    let t = f.fstp();
    f.fld(t);
    let y = f.fst();
    f.fld(a[2]);
    f.fsub(b[2]);
    let z = f.fstp();
    f.fxch(1);
    f.fabs();
    let t = f.fstp();
    f.fld(t);
    f.fld(fb(EPS));
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if sw.any(0x41) {
        // 0x937FB0
        f.fstp_st(1);
        f.fstp_st(0);
    } else {
        f.fxch(1);
        f.fabs();
        let t = f.fstp();
        if !f.fcomp(t).any(0x41) {
            // 0x937ED4: |x| and |y| below EPS, the perpendicular in the x-y plane
            f.fld(y);
            f.fld_st(0);
            f.fldz();
            f.fmul_to(1);
            f.fld(z);
            f.fld_st(0);
            f.fmul_st(2);
            f.fsubp(3);
            f.fxch(2);
            let r0 = f.fstp();
            f.fld(r0);
            out[0] = f.fst();
            f.fld(x);
            f.fmul_st(2);
            f.fsub_to(3);
            f.fxch(3);
            let r1 = f.fstp();
            f.fld(r1);
            out[1] = f.fst();
            f.fxch(3);
            f.fsubrp(4);
            f.fxch(3);
            let r2 = f.fstp();
            f.fld(r2);
            out[2] = f.fst();
            f.fldz();
            out[3] = f.fstp();
            f.fld_st(2);
            f.fld_st(4);
            f.fld_st(2);
            f.fld_st(1);
            f.fmulp(2);
            f.fld_st(2);
            f.fmulp(3);
            f.fxch(1);
            f.faddp(2);
            f.fmul_st(0);
            f.faddp(1);
            let l = f.fstp();
            f.fldz();
            f.fld_st(0);
            f.fld(l);
            let sw = f.fcom_st(1);
            f.fstp_st(1);
            if !sw.even(0x44) {
                return Err(path(0x937F7E));
            }
            f.fstp_st(3);
            f.fstp_st(0);
            f.fstp_st(3);
            f.fstp_st(1);
            f.fstp_st(1);
            f.cisqrt()?;
            let t = f.fstp();
            f.fld(t);
            f.fld1();
            f.fdivrp(1);
            let inv = f.fstp();
            f.fldz();
            f.fld(r0);
            f.fld(r1);
            f.fld(r2);
            // 0x937F8C
            f.fld(inv);
            f.fld_st(0);
            f.fmulp(4);
            f.fxch(3);
            out[0] = f.fstp();
            f.fld_st(2);
            f.fmulp(2);
            f.fxch(1);
            out[1] = f.fstp();
            f.fmul_st(1);
            out[2] = f.fstp();
            f.fmulp(1);
            out[3] = f.fstp();
            return Ok(out);
        }
    }
    // 0x937FB4
    f.sumsq(y, x, z);
    let l = f.fstp();
    f.fldz();
    f.fld_st(0);
    f.fld(l);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(0x937FFC));
    }
    f.fstp_st(1);
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    let inv = f.fstp();
    f.fld(inv);
    f.fld_st(0);
    f.fmul(x);
    let x = f.fstp();
    f.fld_st(0);
    f.fmul(y);
    let y = f.fstp();
    f.fmul(z);
    let z = f.fstp();
    // 0x938025
    f.fld(y);
    f.fldz();
    f.fmul_to(1);
    f.fld(z);
    f.fld_st(0);
    f.fsubr_st(3);
    let t = f.fstp();
    f.fld(t);
    out[0] = f.fst();
    f.fxch(1);
    f.fmul_st(2);
    f.fld(x);
    f.fld_st(0);
    f.fmul_st(4);
    f.fld_st(2);
    f.fsub_st(1);
    let t = f.fstp();
    f.fld(t);
    out[1] = f.fst();
    f.fxch(2);
    let xq = f.g(0);
    f.fsub_st(6);
    let t = f.fstp();
    f.fld(t);
    out[2] = f.fst();
    f.fldz();
    out[3] = f.fstp();
    f.fld_st(4);
    f.fmulp(5);
    f.fld_st(2);
    f.fmulp(3);
    f.fxch(4);
    f.faddp(2);
    f.fld_st(3);
    f.fmulp(4);
    f.fxch(1);
    f.faddp(3);
    f.fxch(2);
    let m = f.fstp();
    f.fld(m);
    if !f.fcomp(fb(EPS_PERP)).even(0x5) {
        // 0x93809D: too short, the other perpendicular
        f.fld(y);
        f.fsub_st(1);
        out[0] = f.fstp();
        f.fsubq(xq);
        out[1] = f.fstp();
        f.fsubrp(2);
        f.fxch(1);
        out[2] = f.fstp();
        f.fldz();
        out[3] = f.fst();
    } else {
        // 0x9380BA
        f.fstp_st(3);
        f.fstp_st(2);
        f.fstp_st(1);
        f.fldz();
    }
    // 0x9380C2
    f.sumsq(out[1], out[0], out[2]);
    let l = f.fstp();
    f.fld_st(0);
    f.fld(l);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(0x93810C));
    }
    f.fstp_st(1);
    f.fstp_st(1);
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    let inv = f.fstp();
    f.fldz();
    f.fld(inv);
    f.fld_st(0);
    f.fmul(out[0]);
    out[0] = f.fstp();
    f.fld(out[1]);
    f.fmul_st(1);
    out[1] = f.fstp();
    f.fld_st(0);
    f.fmul(out[2]);
    out[2] = f.fstp();
    f.fmulp(1);
    out[3] = f.fstp();
    Ok(out)
}

/// The merge's view of its two hulls and the shared vertices.
struct Pair<'a> {
    verts: &'a [[f32; 4]],
    l: Vec<Edge>,
    r: Vec<Edge>,
    blk: Block,
}

impl Pair<'_> {
    fn hull(&self, s: Side) -> &[Edge] {
        match s {
            Side::L => &self.l,
            Side::R => &self.r,
        }
    }
    fn hull_mut(&mut self, s: Side) -> &mut Vec<Edge> {
        match s {
            Side::L => &mut self.l,
            Side::R => &mut self.r,
        }
    }
    fn p(&self, v: u16) -> &[f32; 4] {
        &self.verts[v as usize]
    }
    fn pe(&self, s: Side, e: usize) -> &[f32; 4] {
        self.p(self.hull(s)[e].v)
    }
}

/// `0x938D10(&out, block +8, &left, &right, &hull)`: two segments that lie on one line are merged here
/// (`0x938FC8`–`0x9391E2`, not ported); otherwise out = 0 and the merge goes on. Every car input's merge of
/// two segments has them off one line.
fn two_segments(pr: &Pair) -> Result<(), String> {
    let (nl, nr) = (pr.l.len(), pr.r.len());
    if nl >= 3 {
        return Ok(());
    }
    if nr >= 3 {
        return Err(path(0x938D3A));
    }
    if nl != 2 {
        return Err(path(0x938DA6));
    }
    let lo = pr.l[0].v as u32;
    let hi = pr.l[pr.l[0].twin as usize].v as u32;
    if hi < lo {
        return Err(path(0x938D6B));
    }
    if nr != 2 {
        return Err(path(0x938D80));
    }
    let r0 = pr.r[0].v as u32;
    let r1 = pr.r[pr.r[0].twin as usize].v as u32;
    if r1 < r0 {
        return Err(path(0x938D94));
    }
    let (a, b, c) = (pr.p(lo as u16), pr.p(hi as u16), pr.p(r0 as u16));
    let mut f = Fpu::new();
    let d1 = diff3(b, a);
    f.sumsq(d1[1], d1[0], d1[2]);
    let l1 = f.fstp();
    let d2 = diff3(c, b);
    f.sumsq(d2[1], d2[0], d2[2]);
    let l2 = f.fstp();
    let d3 = diff3(a, c);
    f.sumsq(d3[0], d3[1], d3[2]);
    let _l3 = f.fstp();
    let mut d1 = d1;
    let mut d2 = d2;
    for (d, l, zero) in [(&mut d1, l1, 0x938EECu32), (&mut d2, l2, 0x938F4A)] {
        f.fldz();
        f.fld_st(0);
        f.fld(l);
        let sw = f.fcom_st(1);
        f.fstp_st(1);
        if !sw.even(0x44) {
            return Err(path(zero));
        }
        f.fstp_st(1);
        f.cisqrt()?;
        let t = f.fstp();
        f.fld(t);
        f.fld1();
        f.fdivrp(1);
        let inv = f.fstp();
        f.fldz();
        f.fld(inv);
        for (k, x) in d.iter_mut().enumerate() {
            if k < 2 {
                f.fld_st(0);
            }
            f.fmul(*x);
            *x = f.fstp();
        }
        f.fstp_st(0);
    }
    let e = [st(fsub(ld(d2[0]), ld(d1[0]))), st(fsub(ld(d2[1]), ld(d1[1]))), st(fsub(ld(d2[2]), ld(d1[2])))];
    f.sumsq(e[0], e[1], e[2]);
    let m = f.fstp();
    f.fld(m);
    f.fld(pr.blk.t8);
    if !f.fcompp().any(0x41) {
        return Err(path(0x938FC8));
    }
    Ok(())
}

/// `0x939220(&left, &right, &entry, &normal)`: the first wrap edge, from the first edges' vertices: while
/// a vertex of either hull lies above the plane through the edge (dot > `qword [0xB5AA08]`), the edge moves
/// to it ([`perpendicular`] again), at most 2·(edges of both) rounds.
fn first_wrap(pr: &Pair) -> Result<(Wrap, [f32; 4]), String> {
    let (mut wl, mut wr) = (0usize, 0usize);
    let mut pl = *pr.pe(Side::L, 0);
    let mut pr_ = *pr.pe(Side::R, 0);
    let mut n = perpendicular(&pl, &pr_)?;
    let rounds = (pr.l.len() + pr.r.len()) as i32 * 2;
    if rounds <= 0 {
        return Err(path(0x939298));
    }
    if pr.l.is_empty() {
        return Err(path(0x9392B0));
    }
    if pr.r.is_empty() {
        return Err(path(0x93934C));
    }
    let h = f64::from_bits(H7);
    let mut round = 0;
    loop {
        let mut moved = false;
        for i in (0..pr.l.len()).rev() {
            let q = *pr.pe(Side::L, i);
            let d = diff3(&q, &pl);
            let dot = st(fadd(fadd(fmul(ld(n[1]), ld(d[1])), fmul(ld(n[0]), ld(d[0]))), fmul(ld(n[2]), ld(d[2]))));
            if !compare(ld(dot), h).any(0x41) {
                wl = i;
                pl = q;
                n = perpendicular(&pl, &pr_)?;
                moved = true;
            }
        }
        for i in (0..pr.r.len()).rev() {
            let q = *pr.pe(Side::R, i);
            let d = diff3(&q, &pr_);
            let dot = st(fadd(fadd(fmul(ld(n[0]), ld(d[0])), fmul(ld(n[1]), ld(d[1]))), fmul(ld(n[2]), ld(d[2]))));
            if !compare(ld(dot), h).any(0x41) {
                wr = i;
                pr_ = q;
                n = perpendicular(&pl, &pr_)?;
                moved = true;
            }
        }
        if !moved {
            break;
        }
        n = perpendicular(&pl, &pr_)?;
        round += 1;
        if round >= rounds {
            return Err(path(0x9393F4));
        }
    }
    Ok((Wrap { l: wl, r: wr, parent: None, key: 0xFFFF_FFFF, angle: 0.0 }, n))
}

/// `0x938140(block, &p, &normal, &a, &b)`: the key of candidate p for the wrap edge a–b with face normal
/// `normal`, returned on the x87 stack: the angle between the face and the plane through the edge and p,
/// as 2 − cos on one side and the scaled ratio on the other (the pseudo-angle in [0, 8)).
fn angle_key(p: &[f32; 4], n: &[f32; 4], a: &[f32; 4], b: &[f32; 4], blk: Block) -> Result<f64, String> {
    let mut f = Fpu::new();
    let mut av = diff3(p, a);
    f.sumsq(av[0], av[1], av[2]);
    let l = f.fstp();
    f.fld(l);
    f.fld(blk.t8);
    if !f.fcomp_st(1).any(0x41) {
        return Err(path(0x9381A0));
    }
    let l = f.fstp();
    f.fldz();
    f.fld_st(0);
    f.fld(l);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(0x9381DC));
    }
    f.fstp_st(1);
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    let inv = f.fstp();
    f.fldz();
    f.fld(inv);
    f.fld_st(0);
    f.fmul(av[0]);
    av[0] = f.fstp();
    f.fld_st(0);
    f.fmul(av[1]);
    av[1] = f.fstp();
    f.fmul(av[2]);
    av[2] = f.fstp();
    f.fld(n[0]);
    f.fmul(av[0]);
    f.fld(n[1]);
    f.fmul(av[1]);
    f.faddp(1);
    f.fld(n[2]);
    f.fmul(av[2]);
    f.faddp(1);
    let d = f.fstp();
    f.fld(d);
    f.fchs();
    let nd = f.fstp();
    let b3 = diff3(a, b);
    f.fld(n[2]);
    f.fld(b3[1]);
    f.fld_st(0);
    f.fmulp(2);
    f.fld(n[1]);
    f.fld(b3[2]);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(3);
    f.fsubrp(1);
    let mut c0 = f.fstp();
    f.fld(n[0]);
    f.fmulp(2);
    f.fld(n[2]);
    f.fld(b3[0]);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(3);
    f.fsubrp(1);
    let mut c1 = f.fstp();
    f.fld(n[1]);
    f.fmulp(2);
    f.fmul(n[0]);
    f.fsubp(1);
    let mut c2 = f.fstp();
    f.sumsq(c1, c0, c2);
    let l2 = f.fstp();
    f.fld_st(0);
    f.fld(l2);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(0x9382D8));
    }
    f.fstp_st(1);
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    let inv2 = f.fstp();
    f.fldz();
    f.fld(inv2);
    f.fld_st(0);
    f.fmul(c0);
    c0 = f.fstp();
    f.fld(c1);
    f.fmul_st(1);
    c1 = f.fstp();
    f.fmul(c2);
    c2 = f.fstp();
    f.fld(c1);
    f.fmul(av[1]);
    f.fld(c0);
    f.fmul(av[0]);
    f.faddp(1);
    f.fld(c2);
    f.fmul(av[2]);
    f.faddp(1);
    let e = f.fstp();
    f.fld(e);
    f.fld_st(0);
    f.fld(nd);
    f.fld_st(0);
    f.fmul_st(0);
    f.fld_st(2);
    f.fmulp(3);
    f.faddp(2);
    f.fld(blk.t8);
    let sw = f.fcomp_st(2);
    f.fstp_st(1);
    if !sw.any(0x41) {
        return Err(path(0x938340));
    }
    // 0x938352
    let b30 = blk.t30;
    f.fld_st(0);
    f.fabs();
    let an = f.fstp();
    f.fld(fb(EPS));
    f.fld(an);
    let sw = f.fcom_st(1);
    f.fldq(f64::from_bits(H7));
    if !sw.even(0x5) {
        f.fld_st(4);
        f.fabs();
        let t = f.fstp();
        f.fld(t);
        if !f.fcomp_st(1).even(0x5) {
            return Err(path(0x93838F));
        }
    }
    // 0x9383AF
    f.fld_st(4);
    f.fabs();
    let t = f.fstp();
    f.fld(t);
    let mut k;
    if !f.fcomp_st(2).even(0x5) {
        // 0x9383C4: |e| below |nd|
        f.fstp_st(1);
        f.fstp_st(1);
        f.fstp_st(0);
        f.fld_st(0);
        f.fdivp(2);
        f.fldq(2.0);
        f.fsubrp(2);
        f.fxch(1);
        k = f.fstp();
        if !f.fcomp(fb(NEG_EPS)).even(0x5) {
            return Err(path(0x9383E9));
        }
        // 0x938400
        let t = f.fst();
        f.fld(t);
        f.fadd(k);
    } else {
        // 0x938411
        f.fld_st(4);
        f.fdivp(4);
        f.fxch(3);
        k = f.fstp();
        f.fxch(3);
        let mut four = false;
        if !f.fcomq(f64::from_bits(NEAR_NEG_ONE)).even(0x5) {
            // 0x93842A
            f.fxch(3);
            if !f.fcom_st(1).even(0x5) {
                // 0x938435
                k = fb(KEY_FOUR);
                four = true;
            } else {
                // 0x938441
                f.fxch(3);
            }
        }
        if !four {
            // 0x938443
            f.fld(fb(NEG_EPS));
            let t = if !f.fcomp_st(1).any(0x41) {
                // 0x938452
                fb(KEY_FOUR)
            } else {
                // 0x93845E
                f.fxch(4);
                let t = f.fst();
                f.fxch(4);
                t
            };
            f.fld(t);
            f.fadd(k);
            k = f.fstp();
            f.fxch(3);
        }
        // 0x938474
        f.fld(k);
        f.fld_st(0);
        f.fabs();
        let t = f.fstp();
        f.fld(t);
        f.fld(b30);
        if !f.fcompp().any(0x41) {
            // 0x938491: |k| below the bound, k = 0
            f.fstp_st(1);
            f.fstp_st(0);
            f.fstp_st(2);
            f.fstp_st(1);
            f.fstp_st(0);
            k = f.fst();
            return key_tail(&mut f, k, b30);
        }
        // 0x9384A1
        f.fxch(4);
        let sw = f.fcomp_st(2);
        f.fstp_st(1);
        if !sw.any(0x41) {
            if !f.fcompp().even(0x5) {
                return Err(path(0x9384B7));
            }
        } else {
            // 0x9384C3
            f.fstp_st(0);
            f.fstp_st(0);
        }
        // 0x9384C7
        f.fxch(1);
        let t = f.fst();
        f.fxch(1);
        f.fadd(t);
    }
    // 0x9384D3
    k = f.fstp();
    key_tail(&mut f, k, b30)
}

/// `0x9384D7`–`0x93851E`, the end of [`angle_key`]: k below −bound (`0x9384EA`) or not below 8
/// (`0x938507`) take paths no car input takes; k is returned.
fn key_tail(f: &mut Fpu, k: f32, b30: f32) -> Result<f64, String> {
    f.fld(k);
    f.fld(b30);
    f.fchs();
    if !f.fcomp_st(1).any(0x41) {
        return Err(path(0x9384EA));
    }
    f.fld(fb(KEY_EIGHT));
    if !f.fcomp_st(1).even(0x5) {
        return Err(path(0x938507));
    }
    f.fstp_st(1);
    Ok(f.pop())
}

/// One wrap step's locals in the merge (entry w of the current list): a = P[w.l's vertex] (`pfVar15`), b =
/// P[w.r's vertex] (`pfVar13`), a's vertex index (the callees compare vertex pointers with a), the face
/// normal and the low word of w's vertex key (`movzx ecx, word [esi+0xC]`, `0x93EDCA`).
struct Step {
    n: [f32; 4],
    key16: u16,
    ia: u16,
    a: [f32; 4],
    b: [f32; 4],
}

/// `0x939B10(vertices, block, k, &normal, &edge, &a, &b, &candidates)`: tied candidates re-keyed. When k is
/// below `+0xC` (`0x939C95`) or within `+0xC` of 4 (`0x939BD0`), the normal is turned to the cross product
/// with the wrap edge a − b, normalized; then a point is shifted by normal × (a − b) from the vertex q of
/// `edge` (`0x939D67`–`0x939E58`), and every candidate gets [`angle_key`] against that point and q (in the
/// order the pointer compare of q and a picks), and they are sorted by it.
fn rekey(pr: &Pair, s: &Step, side: Side, k: f32, e: usize, t: &mut [Cand]) -> Result<(), String> {
    let mut f = Fpu::new();
    let tol = fb(TOL_C);
    let mut m = s.n;
    let qv = pr.hull(side)[e].v;
    let q = *pr.p(qv);
    let d = diff3(&s.a, &s.b);
    f.fld(k);
    f.fld(tol);
    let sw = f.fcom_st(1);
    f.fld(d[2]);
    f.fld(d[1]);
    f.fld(d[0]);
    if sw.any(0x41) {
        f.fld_st(3);
        f.fsubrq(8.0);
        if !f.fcomp_st(5).even(0x5) {
            // k above 8 − tolerance
            return Err(path(0x939BA1));
        }
        // 0x939BA7
        f.fxch(4);
        f.fsubq(4.0);
        let t4 = f.fstp();
        f.fld(t4);
        f.fabs();
        let a4 = f.fstp();
        f.fld(a4);
        let sw = f.fcomp_st(3);
        f.fstp_st(2);
        if !sw.even(0x5) {
            // 0x939BD0: k near 4
            f.fld_st(0);
            f.fld(m[0]);
            f.fld_st(0);
            f.fmulp(2);
            f.fld(m[2]);
            f.fld_st(0);
            f.fmul_st(6);
            f.fsubp(3);
            f.fxch(2);
            let r1 = f.fstp();
            f.fld(m[1]);
            f.fld_st(0);
            f.fmul_st(6);
            f.fld_st(5);
            f.fmulp(3);
            f.fsubrp(2);
            f.fxch(1);
            let r2 = f.fstp();
            f.fld_st(3);
            f.fmulp(2);
            f.fmul_st(2);
            f.fsubp(1);
            let r0 = f.fstp();
            normalize_turn(&mut f, &mut m, [r0, r1, r2], d, 0x939C6A)?;
        }
    } else {
        // 0x939C95: k near 0
        f.fstp_st(4);
        f.fstp_st(2);
        f.fld(m[2]);
        f.fld_st(0);
        f.fmul_st(4);
        f.fld_st(2);
        f.fld(m[0]);
        f.fld_st(0);
        f.fmulp(2);
        f.fxch(2);
        f.fsubrp(1);
        let r1 = f.fstp();
        f.fmul_st(3);
        f.fld(m[1]);
        f.fld_st(0);
        f.fmul_st(6);
        f.fsubp(2);
        f.fxch(1);
        let r2 = f.fstp();
        f.fmul_st(2);
        f.fld_st(3);
        f.fmulp(2);
        f.fsubrp(1);
        let r0 = f.fstp();
        normalize_turn(&mut f, &mut m, [r0, r1, r2], d, 0x939D31)?;
    }
    // 0x939D67: stack [dz, dy, dx]
    f.fld(m[2]);
    f.fld_st(0);
    f.fmul_st(4);
    f.fld_st(2);
    f.fld(m[0]);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(2);
    f.fsubrp(1);
    let s1 = f.fstp();
    f.fmul_st(3);
    f.fld(m[1]);
    f.fld_st(0);
    f.fmulp(6);
    f.fxch(1);
    f.fsubrp(5);
    f.fxch(4);
    let s2 = f.fstp();
    f.fxch(3);
    f.fmulp(1);
    f.fxch(2);
    f.fmulp(1);
    f.fsubp(1);
    let s0 = f.fstp();
    let shifted = [
        st(fadd(ld(q[0]), ld(s0))),
        st(fadd(ld(q[1]), ld(s1))),
        st(fadd(ld(q[2]), ld(s2))),
        st(fadd(ld(q[3]), 0.0)),
    ];
    // 0x939DE2 / 0x939E21 (`cmp esi, edi`: q's vertex pointer against a): [0x30] and [0x40]
    let (ea, eb) = if qv == s.ia { (q, shifted) } else { (shifted, q) };
    if t.is_empty() {
        return Err(path(0x939E64));
    }
    for c in t.iter_mut() {
        let p = *pr.pe(c.side, c.e);
        c.key = st(angle_key(&p, &m, &eb, &ea, pr.blk)?);
    }
    if t.len() <= 1 {
        return Err(path(0x939EA3));
    }
    sort_cands(t);
    Ok(())
}

/// `0x939C2C`–`0x939C90` / `0x939CF3`–`0x939D65`: the turned normal r normalized; w = inv · 0.
fn normalize_turn(f: &mut Fpu, m: &mut [f32; 4], r: [f32; 3], d: [f32; 3], zero: u32) -> Result<(), String> {
    f.fld(r[1]);
    f.fld(r[0]);
    f.fld(r[2]);
    f.fld_st(2);
    f.fmulp(3);
    f.fld_st(1);
    f.fmulp(2);
    f.fxch(2);
    f.faddp(1);
    f.fld_st(1);
    f.fmulp(2);
    f.faddp(1);
    let l = f.fstp();
    f.fldz();
    f.fld_st(0);
    f.fld(l);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(zero));
    }
    for _ in 0..4 {
        f.fstp_st(1);
    }
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    let inv = f.fstp();
    f.fld(d[0]);
    f.fld(d[2]);
    f.fld(d[1]);
    f.fld(inv);
    f.fld_st(0);
    f.fmul(r[0]);
    m[0] = f.fstp();
    f.fld_st(0);
    f.fmul(r[1]);
    m[1] = f.fstp();
    f.fld_st(0);
    f.fmul(r[2]);
    m[2] = f.fstp();
    f.fmulq(0.0);
    m[3] = f.fstp();
    f.fxch(1);
    Ok(())
}

/// `0x93E7F2`–`0x93EDCE`: the face normal of a wrap entry w with a parent: the unit cross product of the
/// parent's edge u = b' − a' (a' and b' its vertices) and w = o − a', o = w's right vertex when w keeps the
/// parent's left one, else w's left vertex (`cmp ecx, edi`, `0x93E80A`); w lane inv · 0.
fn face_normal(pr: &Pair, parent: &Wrap, w: &Wrap) -> Result<[f32; 4], String> {
    let (lv, pv) = (pr.l[w.l].v, pr.l[parent.l].v);
    let pa = *pr.p(pv);
    let pb = *pr.pe(Side::R, parent.r);
    let o = if pv == lv { *pr.pe(Side::R, w.r) } else { *pr.p(lv) };
    let mut f = Fpu::new();
    let mut u = diff3(&pb, &pa);
    f.sumsq(u[0], u[1], u[2]);
    let l = f.fstp();
    f.fldz();
    f.fld_st(0);
    f.fld(l);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(0x93E890));
    }
    f.fstp_st(1);
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    let inv = f.fstp();
    f.fldz();
    f.fld(inv);
    f.fld_st(0);
    f.fmul(u[0]);
    u[0] = f.fstp();
    f.fld(u[1]);
    f.fmul_st(1);
    u[1] = f.fstp();
    f.fmul(u[2]);
    u[2] = f.fstp();
    let mut v = diff3(&o, &pa);
    f.sumsq(v[0], v[1], v[2]);
    let l = f.fstp();
    f.fld_st(0);
    f.fld(l);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(0x93E926));
    }
    f.fstp_st(1);
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    let inv = f.fstp();
    f.fldz();
    f.fld(inv);
    f.fld_st(0);
    f.fmul(v[0]);
    v[0] = f.fstp();
    f.fld(v[1]);
    f.fmul_st(1);
    v[1] = f.fstp();
    f.fmul(v[2]);
    v[2] = f.fstp();
    // 0x93E94C: the cross product
    f.fld(v[2]);
    f.fld_st(0);
    f.fld(u[1]);
    f.fld_st(0);
    f.fmulp(2);
    f.fld(v[1]);
    f.fld_st(0);
    f.fld(u[2]);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(4);
    f.fsubrp(1);
    let mut c0 = f.fstp();
    f.fld_st(2);
    f.fmul(v[0]);
    f.fld(u[0]);
    f.fld_st(0);
    f.fmulp(6);
    f.fxch(1);
    f.fsubrp(5);
    f.fxch(4);
    let mut c1 = f.fstp();
    f.fmul_st(3);
    f.fld_st(1);
    f.fmul(v[0]);
    f.fsubp(1);
    let mut c2 = f.fstp();
    f.fxch(3);
    let w0 = f.fst();
    f.sumsq(c0, c1, c2);
    let m = f.fstp();
    f.fld(m);
    if !f.fcomp(fb(EPS)).even(0x5) {
        return Err(path(0x93E9D1));
    }
    // 0x93ED28
    f.fstp_st(3);
    f.fstp_st(0);
    f.fstp_st(0);
    f.sumsq(c0, c1, c2);
    let m = f.fstp();
    f.fld_st(0);
    f.fld(m);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(0x93ED74));
    }
    f.fstp_st(1);
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    let inv = f.fstp();
    f.fld(inv);
    f.fld_st(0);
    f.fmul(c0);
    c0 = f.fstp();
    f.fld(c1);
    f.fmul_st(1);
    c1 = f.fstp();
    f.fld(c2);
    f.fmul_st(1);
    c2 = f.fstp();
    f.fmul(w0);
    let w = f.fstp();
    Ok([c0, c1, c2, w])
}

/// `0x93E2F0(block, &hull, &normal, key, &edge, &a, &b, &out)`: the candidates of one hull for the wrap
/// edge: around the vertex the edge points to, from its twin (`0x93E313`), next by twin(next(e))
/// (`0x93E399`–`0x93E3AD`), each with [`angle_key`] (4.0 for the vertex `key`, `0x93E32F`); sorted by key
/// (`0x93FD80` with `0x9387B0`); then [`best`].
fn candidates(pr: &Pair, s: &Step, side: Side, e: usize) -> Result<Vec<Cand>, String> {
    let h = pr.hull(side);
    if h.len() == 1 {
        return Err(path(0x93E2FB));
    }
    let start = h[e].twin as usize;
    let mut c = start;
    let mut out = Vec::new();
    loop {
        let key = if h[c].v == s.key16 { fb(KEY_FOUR) } else { st(angle_key(pr.p(h[c].v), &s.n, &s.a, &s.b, pr.blk)?) };
        push_capped(&mut out, Cand { side, e: c, key }, 0x40, 0x93E374)?;
        c = h[h[c].next as usize].twin as usize;
        if c == start {
            break;
        }
    }
    sort_cands(&mut out);
    best(pr, s, side, e, &mut out)?;
    Ok(out)
}

/// `0x93DB00(block, &hull, &normal, &edge, &a, &b, &candidates)`: when the first two keys are within
/// `+0xC` (`0x93DB35`–`0x93DB46`), the leading run within `+0xC` of the first is re-keyed by [`rekey`]
/// with the first key, and the candidates become one: the run's first, with the first key
/// (`0x93DC13`–`0x93DC5A`).
fn best(pr: &Pair, s: &Step, side: Side, e: usize, arr: &mut Vec<Cand>) -> Result<(), String> {
    let tol = ld(fb(TOL_C));
    if arr.len() <= 1 {
        return Ok(());
    }
    if compare(tol, fsub(ld(arr[1].key), ld(arr[0].key))).any(0x41) {
        return Ok(());
    }
    let k0 = arr[0].key;
    let mut t = Vec::new();
    let mut i = 0;
    loop {
        if !compare(tol, fsub(ld(arr[i].key), ld(k0))).even(0x5) {
            break;
        }
        push_capped(&mut t, arr[i], 0x40, 0x93DB9F)?;
        i += 1;
        if i >= arr.len() {
            break;
        }
    }
    rekey(pr, s, side, k0, e, &mut t)?;
    arr[0] = Cand { key: k0, ..t[0] };
    arr.truncate(1);
    Ok(())
}

/// `0x93DCA0(block, vertices, &normal, key, &entry, &a, &b, &left, &right)`: when each side kept one
/// candidate and their keys are within `+0xC` (`0x93DCEE`–`0x93DD15`), both are re-keyed by [`rekey`] with
/// the right one's key, about the entry's left edge (its right edge when the parent's right vertex is
/// the entry's key, `0x93DCD2`–`0x93DCE6`), and the winner's key is halved (`qword [0xBEA940]` = 0.5,
/// `0x93DD90`–`0x93DDA7`).
fn tie_break(pr: &Pair, s: &Step, w: &Wrap, lists: &[Vec<Wrap>], a: &mut [Cand], c: &mut [Cand]) -> Result<(), String> {
    if a.len() != 1 || c.len() != 1 {
        return Ok(());
    }
    let (mut side, mut e) = (Side::L, w.l);
    if let Some((li, ei)) = w.parent {
        if s.key16 == 0xFFFF {
            return Err(path(0x93DCDC));
        }
        if pr.r[lists[li][ei].r].v == s.key16 {
            side = Side::R;
            e = w.r;
        }
    }
    let d = st(fsub(ld(a[0].key), ld(c[0].key)));
    let ad = st(ld(d).abs());
    if compare(ld(fb(TOL_C)), ld(ad)).any(0x41) {
        return Ok(());
    }
    let mut t = [a[0], c[0]];
    rekey(pr, s, side, c[0].key, e, &mut t)?;
    let win = if t[0].side == a[0].side && t[0].e == a[0].e { &mut a[0] } else { &mut c[0] };
    win.key = st(fmul(ld(win.key), 0.5));
    Ok(())
}

/// `0x939ED0(&tolerance, &entry, &left, &right, &next)`: the next wrap step's entries: every candidate of
/// either side within the tolerance (block `+0x20`) of the smaller first key (`0x939EF3`–`0x939F1A`)
/// makes an entry with the angle sum (difference + the entry's), unless an entry with the same two
/// vertices and key is already there (`0x939F83`–`0x939FA5`, `0x93A0A0`–`0x93A0BB`).
fn advance(pr: &Pair, tol: f32, from: (usize, usize), w: &Wrap, a: &[Cand], c: &[Cand], next: &mut Vec<Wrap>) -> Result<(), String> {
    if a.is_empty() {
        return Err(path(0x939EE4));
    }
    if c.is_empty() {
        return Err(path(0x939EF6));
    }
    let mn = if compare(ld(c[0].key), ld(a[0].key)).any(0x41) { c[0].key } else { a[0].key };
    let (lv, rv) = (pr.l[w.l].v, pr.r[w.r].v);
    for (sidx, cands) in [(Side::L, a), (Side::R, c)] {
        for cand in cands {
            let d = st(fsub(ld(cand.key), ld(mn)));
            if !compare(ld(tol), ld(d)).even(0x5) {
                break;
            }
            let angle = st(fadd(ld(d), ld(w.angle)));
            let (nl, nr, key, dup, grow) = match sidx {
                Side::L => (cand.e, w.r, lv as u32, 0x93A02A, 0x939FC3),
                Side::R => (w.l, cand.e, rv as u32, 0x93A143, 0x93A0D6),
            };
            let (vl, vr) = (pr.l[nl].v, pr.r[nr].v);
            if let Some(x) = next.iter().find(|x| pr.l[x.l].v == vl && pr.r[x.r].v == vr && x.key == key) {
                if !compare(ld(angle), ld(x.angle)).any(0x41) {
                    return Err(path(dup));
                }
                continue;
            }
            push_capped(next, Wrap { l: nl, r: nr, parent: Some(from), key, angle }, 0x10, grow)?;
        }
    }
    Ok(())
}

/// `0x93E400(&left, &right, &list, &cycle)`: whether the wrap has closed: for each entry in order, its
/// parents are walked (`0x93E46B`–`0x93E521`) collecting the edge pairs; a parent with the entry's edges
/// and key closes the cycle when [`mark`] accepts it on both hulls (`0x93E49B`–`0x93E4E1`).
fn close(pr: &mut Pair, lists: &[Vec<Wrap>]) -> Result<Option<Vec<(usize, usize)>>, String> {
    let list = lists.last().expect("a list");
    if list.is_empty() {
        return Err(path(0x93E418));
    }
    for w in list {
        let mut cyc = vec![(w.l, w.r)];
        let mut p = w.parent;
        if p.is_none() {
            return Err(path(0x93E470));
        }
        while let Some((li, ei)) = p {
            let x = lists[li][ei];
            if x.l == w.l && x.r == w.r && x.key == w.key {
                if !mark(pr, Side::L, &cyc)? {
                    return Err(path(0x93E4DA));
                }
                if !mark(pr, Side::R, &cyc)? {
                    return Err(path(0x93E4E1));
                }
                return Ok(Some(cyc));
            }
            push_capped(&mut cyc, (x.l, x.r), 0x80, 0x93E4F5)?;
            p = x.parent;
        }
    }
    Ok(None)
}

/// `0x93DF70(&out, &hull, &other edges, left?, &cycle)`: the hull's faces split by the cycle. Every flag
/// word is zeroed (`0x93DF90`); then over the cycle's distinct edges of this side, from the last: the
/// inner edges (the twin of a left edge, a right edge) get 3, the outer ones 1 (0 → 1) or 2 (3 → 2), the
/// faces behind them are filled by [`fill`] (1 from a 1-edge, 3 from a 3-twin), and the result is 1 when
/// every flag ended nonzero. The arms where a flag repeats or a face is left unmarked are not ported.
fn mark(pr: &mut Pair, side: Side, cyc: &[(usize, usize)]) -> Result<bool, String> {
    let left = side == Side::L;
    let sel = |c: &(usize, usize)| if left { c.0 } else { c.1 };
    let h = pr.hull_mut(side);
    if h.is_empty() {
        return Err(path(0x93DF89));
    }
    for e in h.iter_mut() {
        e.flags = 0;
    }
    let n = cyc.len();
    if n == 0 {
        return Err(path(0x93DFBD));
    }
    // 0x93DFB7: the inner edges get 3
    let mut prev = sel(&cyc[0]);
    let mut count = 0;
    for c in cyc.iter().rev() {
        let p = sel(c);
        if p == prev {
            continue;
        }
        count += 1;
        prev = p;
        let e = if left { h[p].twin as usize } else { p };
        if h[e].flags == 3 {
            return Err(path(0x93DFF4));
        }
        h[e].flags = 3;
    }
    // 0x93E008: no distinct inner edge, so every face is on one side: out = 1 (0x93E00C–0x93E01A)
    if count == 0 {
        return Ok(true);
    }
    // 0x93E02A: the outer edges
    let mut prev = sel(&cyc[0]);
    for c in cyc.iter().rev() {
        let p = sel(c);
        if p == prev {
            continue;
        }
        prev = p;
        let e = if left { p } else { h[p].twin as usize };
        match h[e].flags {
            0 => h[e].flags = 1,
            1 => return Err(path(0x93E07A)),
            3 => h[e].flags = 2,
            _ => return Err(path(0x93E07F)),
        }
    }
    // 0x93E099: the faces
    let mut prev = sel(&cyc[0]);
    for c in cyc.iter().rev() {
        let p = sel(c);
        if p == prev {
            continue;
        }
        prev = p;
        let e = if left { p } else { h[p].twin as usize };
        if h[e].flags == 1 {
            fill(h, e, 1)?;
        }
        let t = h[e].twin as usize;
        if h[t].flags == 3 {
            fill(h, t, 3)?;
        }
    }
    // 0x93E175: the 2-edges
    let mut prev = sel(&cyc[0]);
    for c in cyc.iter().rev() {
        let p = sel(c);
        if p == prev {
            continue;
        }
        prev = p;
        let e = if left { p } else { h[p].twin as usize };
        if h[e].flags != 2 {
            continue;
        }
        let mut qprev = sel(&cyc[0]);
        let mut all_two = true;
        for d in cyc.iter().rev() {
            let q = sel(d);
            if q == qprev {
                continue;
            }
            if h[q].flags != 2 {
                all_two = false;
                break;
            }
            qprev = q;
        }
        // 0x93E25A: a face still unmarked is filled with 3 from this edge
        if all_two && h.iter().any(|x| x.flags == 0) {
            fill(h, e, 3)?;
        }
    }
    // 0x93E2B6
    if h.iter().any(|x| x.flags == 0) {
        return Err(path(0x93E2D0));
    }
    Ok(true)
}

/// `0x93DDF0(&out, &hull, &edge, value)` (SecuROM split `[0x244F4B0]` = `0x4FFD0C`, `sub esp, 0x20C`, back
/// to `0x93DDF6`): a flood fill: from the edge's face (next(e) around to e), every edge gets `value`, and
/// each face behind an edge whose twin is still 0 is filled the same way (a stack of 0x80 inline
/// edges). A face edge already 1 or 3 must hold `value` (`0x93DF41`); a 2 stays 2 under 3 (`0x93DF2E`).
fn fill(h: &mut [Edge], start: usize, value: u16) -> Result<(), String> {
    let mut stack = vec![start];
    while let Some(b) = stack.pop() {
        let mut e = b;
        loop {
            e = h[e].next as usize;
            match h[e].flags {
                1 | 3 if h[e].flags != value => return Err(path(0x93DE68)),
                2 if value == 3 => {}
                _ => h[e].flags = value,
            }
            if e == b {
                break;
            }
        }
        let mut s = b;
        loop {
            s = h[s].next as usize;
            let t = h[s].twin as usize;
            if h[t].flags == 0 {
                push_capped(&mut stack, t, 0x80, 0x93DEB5)?;
            }
            if s == b {
                break;
            }
        }
    }
    Ok(())
}

/// `0x93D460(&hull, _, &out, &map)`: the edges flagged 1 or 2 appended to out (`0x93D4C8`–`0x93D4FF`),
/// the map from the hull's edges to their new index (0xFFFF for the dropped), and the appended edges'
/// twin and next renumbered by it (`0x93D520`–`0x93D548`).
fn keep(h: &[Edge], out: &mut Vec<Edge>) -> Result<Vec<u16>, String> {
    if h.is_empty() {
        return Err(path(0x93D4A2));
    }
    let first = out.len();
    let mut map = vec![0u16; h.len()];
    for (i, e) in h.iter().enumerate() {
        if e.flags == 1 || e.flags == 2 {
            map[i] = out.len() as u16;
            push_capped(out, *e, HULL_INLINE, 0x93D4E3)?;
        } else {
            map[i] = 0xFFFF;
        }
    }
    // 0x93D517: nothing kept, nothing renumbered
    for e in &mut out[first..] {
        e.twin = map[e.twin as usize];
        e.next = map[e.next as usize];
    }
    Ok(map)
}

/// `0x93D6A0(&left, &right, &cycle, &hull)`: the merged hull: the kept edges of both ([`keep`]), then
/// per cycle entry from the last two new edges and, unless the kept edge it borders is a 2-edge (whose
/// twin is reused), a third, joined into the band of triangles between the two hulls (`0x93D8A0`–
/// `0x93DA40`); the band closes on itself (`0x93DA4A`–`0x93DA5D`).
fn stitch(pr: &Pair, cyc: &[(usize, usize)]) -> Result<Vec<Edge>, String> {
    let mut out = Vec::new();
    let ml = keep(&pr.l, &mut out)?;
    let mr = keep(&pr.r, &mut out)?;
    // 0x93D7AE: the array reserves room for 3n more edges (0x88CEA0)
    let n = cyc.len();
    if n == 0 {
        return Err(path(0x93D7C3));
    }
    // 0x93D7D4: per entry, the mapped left edge, the mapped twin of the right edge, and three vertices
    struct C16 {
        /// The kept edges' pointers; `None` is the null pointer of a dropped edge (`0x93D823`, `0x93D83E`).
        a: Option<usize>,
        b: Option<usize>,
        w8: u16,
        wc: u16,
        we: u16,
    }
    let kept = |i: u16| (i != 0xFFFF).then_some(i as usize);
    let mut cy = Vec::with_capacity(n);
    for &(l, r) in cyc {
        let le = pr.l[l];
        let re = pr.r[r];
        cy.push(C16 { a: kept(ml[l]), b: kept(mr[re.twin as usize]), w8: le.v, wc: pr.l[le.next as usize].v, we: re.v });
    }
    let k0 = out.len();
    let mut prev_word: u16 = 0xFFFF;
    let mut prev_e2: Option<usize> = None;
    let mut prev = 0usize;
    let blank = Edge { v: 0, twin: 0, next: 0, flags: 0 };
    for i in (0..n).rev() {
        let k1 = out.len();
        out.push(blank);
        let k2 = out.len();
        out.push(blank);
        let c = &cy[i];
        let (dx, cx);
        if c.a == cy[prev].a {
            // 0x93D8E5: the right side advanced; a null edge is read here (0x93D8E8)
            let b = c.b.ok_or_else(|| path(0x93D8E8))?;
            let (t18, k3) = if out[b].flags == 2 {
                (out[b].twin, out[b].twin as usize)
            } else {
                out.push(blank);
                ((out.len() - 1) as u16, out.len() - 1)
            };
            out[k1].v = out[b].v;
            out[k1].next = k2 as u16;
            out[k1].twin = prev_word;
            if let Some(p) = prev_e2 {
                out[p].twin = k1 as u16;
            }
            out[k3].v = c.we;
            out[k3].next = k1 as u16;
            out[k3].twin = b as u16;
            out[b].twin = t18;
            dx = c.w8;
            cx = t18;
        } else {
            // 0x93D982: the left side advanced; a null edge is read here
            let a = c.a.ok_or_else(|| path(0x93D982))?;
            let (t18, k3) = if out[a].flags == 2 {
                (out[a].twin, out[a].twin as usize)
            } else {
                out.push(blank);
                ((out.len() - 1) as u16, out.len() - 1)
            };
            out[k1].v = c.we;
            out[k1].next = t18;
            out[k1].twin = prev_word;
            if let Some(p) = prev_e2 {
                out[p].twin = k1 as u16;
            }
            out[k3].v = c.wc;
            out[k3].next = k2 as u16;
            out[k3].twin = a as u16;
            out[a].twin = t18;
            dx = out[a].v;
            cx = k1 as u16;
        }
        // 0x93DA1A
        out[k2].v = dx;
        prev_word = k2 as u16;
        prev = i;
        out[k2].next = cx;
        prev_e2 = Some(k2);
    }
    let last = prev_e2.expect("one entry");
    out[last].twin = k0 as u16;
    out[k0].twin = prev_word;
    Ok(out)
}

/// `0x93E560(block, &left, &right, &hull)`: two hulls (left of right in x) merged by gift wrapping. From
/// the first wrap edge ([`first_wrap`]), each step takes every entry of the current list, its face
/// normal ([`face_normal`]; the first's from `0x939220`), both sides' candidates ([`candidates`],
/// [`tie_break`]) and the next entries ([`advance`]) into a new list (0x10 inline entries from the thread
/// memory, `0x93E6D3`–`0x93E717`), sorted by angle (`0x93FBF0` with `0x9387E0`); the step closes when
/// [`close`] finds the cycle, and [`stitch`] builds the hull from it. The merge returns 0 then
/// (`0x93F0DC`).
fn merge(verts: &[[f32; 4]], left: &[Edge], right: &[Edge], blk: Block, steps: &mut Vec<StepTrace>) -> Result<Vec<Edge>, String> {
    let mut pr = Pair { verts, l: left.to_vec(), r: right.to_vec(), blk };
    two_segments(&pr)?;
    let (w0, n0) = first_wrap(&pr)?;
    let tol = fb(TOL_20);
    let bound = (pr.l.len() + pr.r.len() + 2) as i32;
    let mut lists: Vec<Vec<Wrap>> = vec![vec![w0]];
    let mut step = 0i32;
    loop {
        if step > bound {
            return Err(path(0x93E6AA));
        }
        // lists[0] is the first entry's inline list; the step lists' hkArray holds 0x40 inline
        if lists.len() > 0x40 {
            return Err(path(0x93E734));
        }
        let cur = lists.len() - 1;
        if lists[cur].is_empty() {
            return Err(path(0x93E76D));
        }
        let mut next = Vec::new();
        for k in 0..lists[cur].len() {
            let w = lists[cur][k];
            let n = match w.parent {
                None => n0,
                Some((li, ei)) => face_normal(&pr, &lists[li][ei], &w)?,
            };
            let s = Step { n, key16: w.key as u16, ia: pr.l[w.l].v, a: *pr.pe(Side::L, w.l), b: *pr.pe(Side::R, w.r) };
            let mut a = candidates(&pr, &s, Side::L, w.l)?;
            let mut c = candidates(&pr, &s, Side::R, w.r)?;
            tie_break(&pr, &s, &w, &lists, &mut a, &mut c)?;
            advance(&pr, tol, (cur, k), &w, &a, &c, &mut next)?;
            steps.push((s.n, a, c));
        }
        if next.len() > 1 {
            // 0x9387E0: a.angle < b.angle; no car input has a pair it orders (0x9387F9)
            let ordered = Cell::new(false);
            let hi = next.len() as i32 - 1;
            hoare_quicksort(
                &mut next,
                &|a: &Wrap, b: &Wrap| {
                    let lt = ld(a.angle) < ld(b.angle);
                    if lt {
                        ordered.set(true);
                    }
                    lt
                },
                0,
                hi,
            );
            if ordered.get() {
                return Err(path(0x9387F9));
            }
        }
        lists.push(next);
        if let Some(cyc) = close(&mut pr, &lists)? {
            return stitch(&pr, &cyc);
        }
        step += 1;
    }
}

/// One top-level call of the hull builder (`0x93F757`): [`build`] over all the vertices, with its [`Trace`].
fn hull(verts: &mut [[f32; 4]], blk: Block) -> Result<(Vec<Edge>, Trace), String> {
    let mut trace = Trace::default();
    let h = build(verts, 0, verts.len() as i32 - 1, blk, &mut trace)?;
    Ok((h, trace))
}

/// `0x93D2B0(hull, &vertices)`: the vertices cut down to the hull's, its edges renumbered.
/// 1. Each edge's vertex gets w = [`HULL_MARK`] (`fld dword [0xB59528]`, `fst dword` per edge,
///    `0x93D2B4`–`0x93D2DF`).
/// 2. In order, a vertex whose w compares equal to the mark (`fcom`, `test ah, 0x44`, `jp`, `0x93D343`–
///    `0x93D34C`; a NaN is unordered, not equal) is copied, all four lanes (`fld`/`fstp dword`), to the next
///    kept place, and the map takes its new index (`0x93D34E`–`0x93D373`); another gets -1 in the map
///    (`0x93D378`, only template rows drop a vertex). The count becomes the kept number (`0x93D3BB`).
/// 3. Each edge's vertex is replaced by the low word of its map entry (`0x93D3C3`–`0x93D3DA`).
/// 4. Each edge's (new) vertex gets w = 0 (`fldz`, `fst dword`, `0x93D42C`–`0x93D448`).
///
/// Every kept vertex is an edge's (no other w equals the mark: the loop zeroed every w before the hull
/// builder, `0x93F72F`), so step 4 leaves every w 0, and no edge reads a -1. The map is thread memory
/// (`0x93D2F4`–`0x93D312`, freed `0x93D3DC`–`0x93D3F0`); its overflow and free arms (`0x93D314`,
/// `0x93D3F2`) depend on the running thread's free stack area and are not modelled (see the module doc).
/// The growth arm `0x93D39D` (capacity below the kept number) cannot run: the kept number is at most the
/// count. The free of the map's hkArray `0x93D404` cannot run: its capacity word has the
/// "not owned" bit set (`or esi, 0x80000000`, `0x93D324`; `js` at `0x93D402`).
fn reduce(hull: &mut [Edge], v: &mut Vec<[f32; 4]>) {
    let mark = fb(HULL_MARK);
    for e in hull.iter() {
        v[e.v as usize][3] = mark;
    }
    let mut map = vec![u32::MAX; v.len()];
    let mut kept = 0usize;
    for (i, m) in map.iter_mut().enumerate() {
        if compare(ld(mark), ld(v[i][3])).even(0x44) {
            continue;
        }
        v[kept] = v[i];
        *m = kept as u32;
        kept += 1;
    }
    v.truncate(kept);
    for e in hull.iter_mut() {
        e.v = map[e.v as usize] as u16;
    }
    for e in hull.iter() {
        v[e.v as usize][3] = 0.0;
    }
}

/// `0x9399E0(&vertices)`: the vertices whose w compares equal to 0 (`fldz`, `fcom dword`, `test ah, 0x44`,
/// `jp`; -0.0 is equal) kept in order, four at a time (`0x939A09`–`0x939AA6`), then the rest one at a time
/// (`0x939AB1`–`0x939ADC`; a count below four goes straight there, `0x9399F8`); the count becomes the kept
/// number (`0x939B07`). The four-at-a-time loop and the one-at-a-time loop test and copy alike, so the result
/// is the in-order retain of the vertices whose w compares equal to 0. The growth arm `0x939AF3` cannot run
/// (the kept number is at most the count).
fn keep_zero_w(v: &mut Vec<[f32; 4]>) {
    v.retain(|p| !compare(0.0, ld(p[3])).even(0x44));
}

/// One pass of [`hull_loop`]: the vertices the hull builder got, and its [`Trace`].
type Pass = (Vec<[f32; 4]>, Trace);

/// `0x93F630`'s loop (`0x93F70C`–`0x93F78F`) on the welded vertices, each pass
/// - every w zeroed (`fldz`, `fst dword` per vertex, `0x93F728`–`0x93F740`),
/// - the hull's edge count set to 0 (`0x93F742`) and the hull builder over all the vertices ([`hull`],
///   `0x93F757`),
/// - [`reduce`] (`0x93F75E`), [`keep_zero_w`] (`0x93F764`), [`simplify`] over vertices 0..n − 1 (`0x93F779`),
///   [`keep_zero_w`] (`0x93F77F`).
///
/// The loop ends after the first pass whose [`simplify`] marks nothing and that follows one that marked
/// nothing: its out byte is `al` at the loop's test (`0x93F784`), `cl` is (`al` == 0) as it stood at the pass's
/// start (`sete`, `0x93F723`), and `al` starts 1 (`0x93F70F`). So with the block's byte 0 clear it runs twice.
///
/// Returns the last pass's hull, renumbered to the vertices its [`reduce`] left, and per pass the vertices the
/// hull builder got and its [`Trace`].
fn hull_loop(v: &mut Vec<[f32; 4]>, blk: Block) -> Result<(Vec<Edge>, Vec<Pass>), String> {
    let mut passes = Vec::new();
    let mut marked_before = true;
    loop {
        for p in v.iter_mut() {
            p[3] = 0.0;
        }
        let entry = v.clone();
        let (mut h, trace) = hull(v, blk)?;
        reduce(&mut h, v);
        keep_zero_w(v);
        let last = v.len() as i32 - 1;
        let marked = simplify(v, &mut h, 0, last, blk)?;
        keep_zero_w(v);
        passes.push((entry, trace));
        if !marked_before && !marked {
            return Ok((h, passes));
        }
        marked_before = marked;
    }
}

/// What [`geometry_hull`] leaves: the geometry's vertices, the builder's edges and the loop's passes.
type GeometryHull = (Vec<[f32; 4]>, Vec<Edge>, Vec<Pass>);

/// `0x93F630(block, &points, n, builder, geometry)`: the points copied into the geometry (`fld`/`fstp` per lane;
/// its count is set to 0 first by the SecuROM split `0x93F644`), moved into a unit box when the block's byte 1 is
/// set ([`normalize`], `0x93F6AE`), sorted and welded (`0x93F6B6`–`0x93F6E1`), [`hull_loop`], and moved back
/// ([`restore`], `0x93F7A4`). Byte 2 = 0 skips `0x93B2B0` (`0x93F6E9`). Returns the geometry's vertices, the
/// hull and the loop's passes.
fn geometry_hull(points: &[[f32; 4]], blk: Block) -> Result<GeometryHull, String> {
    let mut v: Vec<[f32; 4]> = points.iter().map(|p| core::array::from_fn(|k| st(ld(p[k])))).collect();
    let frame = if blk.normalize && !v.is_empty() { Some(normalize(&mut v)?) } else { None };
    sort_and_weld(&mut v, fb(WELD_TOLERANCE));
    let (h, passes) = hull_loop(&mut v, blk)?;
    if let Some((extent, center)) = frame {
        restore(&mut v, extent, center);
    }
    Ok((v, h, passes))
}

// ---------------------------------------------------------------------------------------------------------
// The planes 0x93C0B0, the validity test 0x943290, the triangles 0x93D550
// ---------------------------------------------------------------------------------------------------------

/// A record of `0x93C0B0`'s face array (`[ebp+0x24]`, 32 bytes, `0x93C4EC`–`0x93C531`): the face's plane
/// (`+0`) and its three edges (`+0x10`, `+0x14`, `+0x18`: pointers to the hull's edges e, next(e),
/// next(next(e))), which `0x939410` orders by the vertex they leave (the u16 at `+0`: swapped when the
/// first is above the second, `jbe`; pairs (0, 1), (1, 2), (0, 1)). Every executed reader of the edges
/// (`0x942FE0`, `0x942D00`) reads only that vertex, so the record holds the three vertices in that order.
struct Face {
    plane: [f32; 4],
    v: [u16; 3],
    /// The three edges of the record in the same order as `v` (the edge pointers `0x939410` swaps with the
    /// vertices): indices into the hull's edges.
    e: [usize; 3],
}

/// `0x939410` (ecx = the record): the three vertices in order.
fn order3(mut v: [u16; 3]) -> [u16; 3] {
    if v[0] > v[1] {
        v.swap(0, 1);
    }
    if v[1] > v[2] {
        v.swap(1, 2);
    }
    if v[0] > v[1] {
        v.swap(0, 1);
    }
    v
}

/// `0x939410` on the record's edges: the edges in the order [`order3`] gives their vertices (the same three
/// compare-and-swaps, a swap when the first vertex is above the second).
fn order3_edges(mut v: [u16; 3], mut e: [usize; 3]) -> [usize; 3] {
    if v[0] > v[1] {
        v.swap(0, 1);
        e.swap(0, 1);
    }
    if v[1] > v[2] {
        v.swap(1, 2);
        e.swap(1, 2);
    }
    if v[0] > v[1] {
        e.swap(0, 1);
    }
    e
}

/// The plane of the face (p0, p1, p2) (`0x93C16F`–`0x93C4BC`): a = p0 − p1 and b = p2 − p1, each
/// normalized; n = a × b (floats); the plane's w 0 (`0x93C3A0`); |n|² against the tolerance block's `+8`
/// ([`TOL_8`]; a smaller one drops the face, `0x93C3CD`, which no input takes); n normalized, w = n·p0 · 0
/// (`qword [0xBEA968]`), then w = −(n·p0). The x87 stack starts with the zero `0x93C0BF` pushes; the
/// growth arm of the plane array pops it and pushes it again (`0x93C132`/`0x93C143`).
fn face_plane(p0: &[f32; 4], p1: &[f32; 4], p2: &[f32; 4], t8: f32) -> Result<[f32; 4], String> {
    let mut f = Fpu::new();
    let mut plane = [0.0f32; 4];
    f.fldz();
    // 0x93C16F: a = p0 − p1, [esp+0x30]
    f.fld(p0[0]);
    f.fsub(p1[0]);
    let mut a0 = f.fstp();
    f.fld(p0[1]);
    f.fsub(p1[1]);
    let mut a1 = f.fstp();
    f.fld(p0[2]);
    f.fsub(p1[2]);
    let mut a2 = f.fstp();
    f.sumsq(a0, a1, a2);
    let l = f.fstp();
    f.fld_st(0);
    f.fld(l);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(0x93C26D));
    }
    f.fstp_st(1);
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    let inv = f.fstp();
    f.fldz();
    // 0x93C273
    f.fld(inv);
    f.fld_st(0);
    f.fmul(a0);
    a0 = f.fstp();
    f.fld(a1);
    f.fmul_st(1);
    a1 = f.fstp();
    f.fmul(a2);
    a2 = f.fstp();
    // 0x93C293: b = p2 − p1, [esp+0x50]
    f.fld(p2[0]);
    f.fsub(p1[0]);
    let mut b0 = f.fstp();
    f.fld(p2[1]);
    f.fsub(p1[1]);
    let mut b1 = f.fstp();
    f.fld(p2[2]);
    f.fsub(p1[2]);
    let mut b2 = f.fstp();
    f.fld(b0);
    f.fld(b1);
    f.fld(b2);
    f.fld_st(2);
    f.fmulp(3);
    f.fld_st(1);
    f.fmulp(2);
    f.fxch(2);
    f.faddp(1);
    f.fld_st(1);
    f.fmulp(2);
    f.faddp(1);
    let l = f.fstp();
    f.fld_st(0);
    f.fld(l);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(0x93C311));
    }
    f.fstp_st(1);
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    // 0x93C313
    let inv = f.fstp();
    f.fld(inv);
    f.fld_st(0);
    f.fmul(b0);
    b0 = f.fstp();
    f.fld(b1);
    f.fmul_st(1);
    b1 = f.fstp();
    f.fmul(b2);
    b2 = f.fstp();
    // 0x93C33A: n = a × b
    f.fld(b2);
    f.fld_st(0);
    f.fld(a1);
    f.fld_st(0);
    f.fmulp(2);
    f.fld(b1);
    f.fld_st(0);
    f.fld(a2);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(4);
    f.fsubrp(1);
    let n0 = f.fstp();
    f.fld(n0);
    plane[0] = f.fst();
    f.fld(b0);
    f.fld_st(0);
    f.fmulp(5);
    f.fld(a0);
    f.fld_st(0);
    f.fmulp(7);
    f.fxch(5);
    f.fsubrp(6);
    f.fxch(5);
    let n1 = f.fstp();
    f.fld(n1);
    plane[1] = f.fst();
    f.fxch(2);
    f.fmulp(4);
    f.fxch(2);
    f.fmulp(4);
    f.fxch(2);
    f.fsubrp(3);
    f.fxch(2);
    let n2 = f.fstp();
    f.fld(n2);
    plane[2] = f.fst();
    f.fldz();
    plane[3] = f.fst();
    // 0x93C3A3: |n|²
    f.fld_st(2);
    f.fld_st(4);
    f.fld_st(3);
    f.fld_st(1);
    f.fmulp(2);
    f.fld_st(2);
    f.fmulp(3);
    f.fxch(1);
    f.faddp(2);
    f.fmul_st(0);
    f.faddp(1);
    let l = f.fstp();
    f.fld(l);
    f.fld(t8);
    if !f.fcomp_st(1).any(0x41) {
        return Err(path(0x93C3CD));
    }
    // 0x93C40A
    let l = f.fstp();
    f.fld_st(0);
    f.fld(l);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    if !sw.even(0x44) {
        return Err(path(0x93C44C));
    }
    f.fstp_st(4);
    f.fstp_st(2);
    f.fstp_st(0);
    f.fstp_st(0);
    f.cisqrt()?;
    let t = f.fstp();
    f.fld(t);
    f.fld1();
    f.fdivrp(1);
    let inv = f.fstp();
    f.fld(n2);
    f.fld(n1);
    f.fld(n0);
    f.fldz();
    // 0x93C458
    f.fld(inv);
    f.fld_st(0);
    f.fmulp(3);
    f.fxch(2);
    let x = f.fstp();
    f.fld(x);
    plane[0] = f.fst();
    f.fld_st(2);
    f.fmulp(4);
    f.fxch(3);
    let y = f.fstp();
    f.fld(y);
    plane[1] = f.fst();
    f.fld_st(2);
    f.fmulp(5);
    f.fxch(4);
    let z = f.fstp();
    f.fld(z);
    plane[2] = f.fst();
    f.fxch(2);
    f.fmulq(0.0);
    plane[3] = f.fstp();
    // 0x93C49C: w = −(n·p0)
    f.fld(p0[1]);
    f.fmulp(4);
    f.fld(p0[0]);
    f.fmulp(3);
    f.fxch(3);
    f.faddp(2);
    f.fmul(p0[2]);
    f.faddp(1);
    let d = f.fstp();
    f.fld(d);
    f.fchs();
    plane[3] = f.fstp();
    Ok(plane)
}

/// `[0xBEAB0C]` (1e-6), the bound `0x939750` tests its flip dot against (`0x939844`).
const FLIP_BOUND: u32 = 0x3586_37BD;
/// `[0xBEAA2C]` (-0.0), the w `0x939750` writes on a flipped plane (`0x939863`).
const FLIPPED_W: u32 = 0x8000_0000;
/// `qword [0xB58930]`: a plane whose squared normal length (an f32) is not above it is dropped (`0x939892`).
const PLANE_MIN_LEN2: u64 = 0x3F1A_36E2_E000_0000;

/// `0x939750(&v, &p, &q, &r, &planes)` (cdecl; the second half `0x93976D` is reached through the SecuROM hop
/// `0x4DD6FB`, `and eax,[0x245D730]` = `0x3FFFFFFF`, the capacity mask of the hkArray): appends to the planes
/// the plane through the edge p–q whose normal is (p − q) × v, flipped toward r, normalized (`0x939750`
/// builds the planar hull's side planes).
/// - `0x939785`–`0x939805`: d = p − q; n = (d₂·v₁ − d₁·v₂, v₂·d₀ − v₀·d₂, v₀·d₁ − v₁·d₀) each lane stored as an
///   f32, w 0.
/// - `0x93980A`–`0x939869`: e = r − q; when n·e is above `[0xBEAB0C]` (`fcomp`, `test ah, 0x41`) the lanes are
///   negated and w is `[0xBEAA2C]`.
/// - `0x939872`–`0x939892`: l = |n|² (an f32); not above `[0xB58930]` (or a NaN): the plane is dropped again
///   (`0x939937`, the size is the old size).
/// - `0x9398A3`–`0x939930`: n scaled by 1/√l (`_CIsqrt`; 0 for an l of 0, `0x9398CD`), w = −(n·p).
///
/// `planes` is the hkArray's items; the array's growth (`0x88CEA0`, new capacity the larger of twice the
/// capacity and the new size, `0x93976D`–`0x939777`) is the Vec's own.
#[doc(hidden)]
pub fn planar_face_plane(v: &[f32; 3], p: &[f32; 4], q: &[f32; 4], r: &[f32; 4], planes: &mut Vec<[f32; 4]>) -> Result<(), String> {
    let mut f = Fpu::new();
    // 0x939793: d = p − q
    f.fld(p[0]);
    f.fsub(q[0]);
    let d0 = f.fstp();
    f.fld(p[1]);
    f.fsub(q[1]);
    let d1 = f.fstp();
    f.fld(p[2]);
    f.fsub(q[2]);
    let d2 = f.fstp();
    // 0x9397B2
    f.fld(v[2]);
    f.fld(d0);
    f.fld_st(0);
    f.fmulp(2);
    f.fld(v[0]);
    f.fld(d2);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(3);
    f.fsubrp(1);
    let n1 = f.fstp();
    // 0x9397CF
    f.fld(v[0]);
    f.fld(d1);
    f.fld_st(0);
    f.fmulp(2);
    f.fld(v[1]);
    f.fmulp(3);
    f.fxch(1);
    f.fsubrp(2);
    f.fxch(1);
    let n2 = f.fstp();
    // 0x9397E8
    f.fld(v[1]);
    f.fmulp(2);
    f.fmul(v[2]);
    f.fsubp(1);
    let n0 = f.fstp();
    let mut n = [n0, n1, n2, 0.0];
    f.fld(n1);
    f.fld(n2);
    f.fldz();
    // 0x93980A: e = r − q
    f.fld(r[0]);
    f.fsub(q[0]);
    let e0 = f.fstp();
    f.fld(r[1]);
    f.fsub(q[1]);
    let e1 = f.fstp();
    f.fld(r[2]);
    f.fsub(q[2]);
    let e2 = f.fstp();
    f.fld(n[0]);
    f.fmul(e0);
    f.fld(e1);
    f.fmul_st(4);
    f.faddp(1);
    f.fld(e2);
    f.fmul_st(3);
    f.faddp(1);
    let dot = f.fstp();
    f.fld(dot);
    if !f.fcomp(fb(FLIP_BOUND)).any(0x41) {
        f.fld(n[0]);
        f.fchs();
        n[0] = f.fstp();
        f.fxch(2);
        f.fchs();
        n[1] = f.fstp();
        f.fchs();
        n[2] = f.fstp();
        n[3] = fb(FLIPPED_W);
    } else {
        f.fstp_st(2);
        f.pop();
    }
    // 0x939872: l = (n1·n1 + n0·n0) + n2·n2
    f.fld(n[1]);
    f.fld(n[0]);
    f.fld(n[2]);
    f.fld_st(1);
    f.fmulp(2);
    f.fld_st(2);
    f.fmulp(3);
    f.fxch(1);
    f.faddp(2);
    f.fmul_st(0);
    f.faddp(1);
    let l = f.fstp();
    f.fld(l);
    if !f.fcomq(f64::from_bits(PLANE_MIN_LEN2)).any(0x41) {
        let l = f.fstp();
        f.fld_st(0);
        f.fld(l);
        let sw = f.fcom_st(1);
        f.fstp_st(1);
        if sw.even(0x44) {
            f.fstp_st(1);
            f.cisqrt()?;
            let t = f.fstp();
            f.fld(t);
            f.fld1();
            f.fdivrp(1);
        } else {
            f.pop();
        }
        // 0x9398CF
        let inv = f.fstp();
        f.fld(n[0]);
        f.fld(inv);
        f.fld_st(0);
        f.fmulp(2);
        f.fxch(1);
        let x = f.fstp();
        f.fld(x);
        n[0] = f.fst();
        f.fld(n[1]);
        f.fmul_st(2);
        let y = f.fstp();
        f.fld(y);
        n[1] = f.fst();
        f.fld_st(2);
        f.fmul(n[2]);
        let z = f.fstp();
        f.fld(z);
        n[2] = f.fst();
        f.fld(n[3]);
        f.fmulp(4);
        f.fxch(3);
        n[3] = f.fstp();
        // 0x939913: w = −((x·p₀ + y·p₁) + z·p₂)
        f.fld(p[0]);
        f.fmulp(2);
        f.fmul(p[1]);
        f.faddp(1);
        f.fld(p[2]);
        f.fmulp(2);
        f.faddp(1);
        let d = f.fstp();
        f.fld(d);
        f.fchs();
        n[3] = f.fstp();
        planes.push(n);
    }
    Ok(())
}

/// `0x938520(&out, edges, e3, e4, e5, e6)` (cdecl; the two plane pointers the caller pushes after them are not
/// read): whether the edge pairs (e3, e4) and (e5, e6) both leave one vertex from two distinct edges whose
/// twins leave two different vertices, and the second check (`0x93862D`–`0x938707`) passes for (e3, e5, e6)
/// and for (e3, e5, e4). `edges` holds each edge's (vertex, twin) (u16 at `+0` and `+2` of the 8-byte
/// records); an edge is named by its index (the exe's pointer equality is index equality).
#[doc(hidden)]
pub fn edge_pairs(edges: &[(u16, u16)], e: [usize; 4]) -> Result<bool, String> {
    let at = |i: usize| edges.get(i).copied().ok_or_else(|| path(0x93_8520));
    let v = |i: usize| at(i).map(|r| r.0);
    let tw = |i: usize| at(i).map(|r| usize::from(r.1));
    let vt = |i: usize| -> Result<u16, String> { v(tw(i)?) };
    let [e3, e4, e5, e6] = e;
    // 0x93852F..0x938563: a pair of distinct edges leaving one vertex whose twins leave different ones
    let pair = |a: usize, b: usize| -> Result<bool, String> { Ok(a != b && v(a)? == v(b)? && vt(a)? != vt(b)?) };
    if !(pair(e3, e4)? && pair(e5, e6)?) {
        return Ok(false);
    }
    // 0x93862D..0x938707 (and the same code for e4 at 0x9386DF), for the edge `x` = e6 then e4
    let side = |x: usize| -> Result<bool, String> {
        let first = (e3 == x || v(e3)? != v(x)? || vt(e3)? != vt(x)?) && e5 != x && v(e5)? == v(x)? && vt(e5)? == vt(x)?;
        let second = first || vt(e3)? != v(x)? || vt(x)? != v(e3)? || tw(e3)? == x;
        if !second {
            return Ok(true);
        }
        if vt(e5)? != v(x)? || vt(x)? != v(e5)? {
            return Ok(true);
        }
        Ok(tw(e5)? == x)
    };
    Ok(side(e6)? && side(e4)?)
}

/// The side planes `0x93C0B0` builds for a pair of opposite faces A and B (`0x93C64A`–`0x93C8D4`): `a` and `b`
/// are their edges (A's `e0`, `e1`, `e2` at `+0x10`, `+0x14`, `+0x18` of its record, B's likewise, in the record's
/// order), `b_plane` B's plane, `edges` each hull edge's (vertex, twin). The normal handed to
/// [`planar_face_plane`] is B's plane negated (`0x93C64D`–`0x93C691`). Then, each with [`edge_pairs`] on
/// the edges named here and a call of `0x939750(−n_B, p, q, r)`:
/// - (a₀, b₀, a₁, b₁) or (a₀, b₀, a₁, b₂): p, q, r = vertex of a₀, a₁, a₂ (`0x93C6FA`);
/// - (a₀, b₀, a₂, b₁) or (a₀, b₀, a₂, b₂): p, q, r = a₀, a₂, a₁ (`0x93C7AE`);
/// - (a₁, b₀, a₂, b₁), (a₁, b₀, a₂, b₂) or (a₁, b₁, a₂, b₂): p, q, r = a₁, a₂, a₀ (`0x93C89B`).
#[doc(hidden)]
pub fn planar_side_planes(
    b_plane: &[f32; 4],
    a: [usize; 3],
    b: [usize; 3],
    edges: &[(u16, u16)],
    verts: &[[f32; 4]],
    planes: &mut Vec<[f32; 4]>,
) -> Result<(), String> {
    let n = [-b_plane[0], -b_plane[1], -b_plane[2]];
    let vert = |e: usize| -> Result<&[f32; 4], String> {
        let v = edges.get(e).ok_or_else(|| path(0x93_C64A))?.0;
        verts.get(usize::from(v)).ok_or_else(|| path(0x93_C64A))
    };
    let [a0, a1, a2] = a;
    let [b0, b1, b2] = b;
    if edge_pairs(edges, [a0, b0, a1, b1])? || edge_pairs(edges, [a0, b0, a1, b2])? {
        planar_face_plane(&n, vert(a0)?, vert(a1)?, vert(a2)?, planes)?;
    }
    if edge_pairs(edges, [a0, b0, a2, b1])? || edge_pairs(edges, [a0, b0, a2, b2])? {
        planar_face_plane(&n, vert(a0)?, vert(a2)?, vert(a1)?, planes)?;
    }
    if edge_pairs(edges, [a1, b0, a2, b1])? || edge_pairs(edges, [a1, b0, a2, b2])? || edge_pairs(edges, [a1, b1, a2, b2])? {
        planar_face_plane(&n, vert(a1)?, vert(a2)?, vert(a0)?, planes)?;
    }
    Ok(())
}

/// The plane `0x93C0B0` writes to its `&out` when the planar flag is set (`0x93C917`–`0x93CA9B`): the normal
/// (v₀ − v₂) × (v₀ − v₁)'s lanes `(d₂ᵧ…)` as the code orders them, scaled by 1/√|n|² (0 for a zero length, `0x93CA32`),
/// w = −(n·v₀); `v0`, `v1`, `v2` are the first three vertices of the geometry.
#[doc(hidden)]
pub fn planar_normal(v0: &[f32; 4], v1: &[f32; 4], v2: &[f32; 4]) -> Result<[f32; 4], String> {
    let mut f = Fpu::new();
    let mut out = [0f32; 4];
    // 0x93C92B: d1 = v0 − v1, d2 = v0 − v2
    f.fld(v0[0]);
    f.fsub(v1[0]);
    let d1x = f.fstp();
    f.fld(v0[1]);
    f.fsub(v1[1]);
    let d1y = f.fstp();
    f.fld(v0[2]);
    f.fsub(v1[2]);
    let d1z = f.fstp();
    f.fld(v0[0]);
    f.fsub(v2[0]);
    let d2x = f.fstp();
    f.fld(v0[1]);
    f.fsub(v2[1]);
    let d2y = f.fstp();
    f.fld(v0[2]);
    f.fsub(v2[2]);
    let d2z = f.fstp();
    // 0x93C96E
    f.fld(d2z);
    f.fld_st(0);
    f.fld(d1y);
    f.fld_st(0);
    f.fmulp(2);
    f.fld(d2y);
    f.fld_st(0);
    f.fld(d1z);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(4);
    f.fsubrp(1);
    let cx = f.fstp();
    f.fld(cx);
    out[0] = f.fst();
    f.fld(d2x);
    f.fld_st(0);
    f.fmulp(5);
    f.fld(d1x);
    f.fld_st(0);
    f.fmulp(7);
    f.fxch(5);
    f.fsubrp(6);
    f.fxch(5);
    let cy = f.fstp();
    f.fld(cy);
    out[1] = f.fst();
    f.fxch(4);
    f.fmulp(2);
    f.fxch(4);
    f.fmulp(2);
    f.fsubrp(1);
    let cz = f.fstp();
    f.fld(cz);
    out[2] = f.fst();
    f.fldz();
    out[3] = f.fst();
    // 0x93C9DC: |c|² = (cy·cy + cx·cx) + cz·cz
    f.fld_st(2);
    f.fld_st(4);
    f.fld_st(3);
    f.fld_st(1);
    f.fmulp(2);
    f.fld_st(2);
    f.fmulp(3);
    f.fxch(1);
    f.faddp(2);
    f.fmul_st(0);
    f.faddp(1);
    let l = f.fstp();
    f.fld_st(0);
    f.fld(l);
    let sw = f.fcom_st(1);
    f.fstp_st(1);
    let inv;
    if sw.even(0x44) {
        f.fstp_st(4);
        f.fstp_st(2);
        f.pop();
        f.pop();
        f.cisqrt()?;
        let t = f.fstp();
        f.fld(t);
        f.fld1();
        f.fdivrp(1);
        inv = f.fstp();
        f.fld(cz);
        f.fld(cy);
        f.fld(cx);
    } else {
        f.pop();
        inv = f.fstp();
        f.fxch(2);
    }
    // 0x93CA3A
    f.fld(inv);
    f.fld_st(0);
    f.fmulp(2);
    f.fxch(1);
    let nx = f.fstp();
    f.fld(nx);
    out[0] = f.fst();
    f.fld_st(1);
    f.fmulp(3);
    f.fxch(2);
    let ny = f.fstp();
    f.fld(ny);
    out[1] = f.fst();
    f.fld_st(1);
    f.fmulp(4);
    f.fxch(3);
    let nz = f.fstp();
    f.fld(nz);
    out[2] = f.fst();
    f.fxch(1);
    f.fmulq(0.0);
    out[3] = f.fstp();
    // 0x93CA7B: w = −(n·v0)
    f.fld(v0[1]);
    f.fmulp(3);
    f.fld(v0[0]);
    f.fmulp(2);
    f.fxch(2);
    f.faddp(1);
    f.fld(v0[2]);
    f.fmulp(2);
    f.faddp(1);
    let d = f.fstp();
    f.fld(d);
    f.fchs();
    out[3] = f.fstp();
    Ok(out)
}

/// `0x93C0B0`'s check of every pair of faces i < j (`0x93C54D`–`0x93C911`): the four lanes of their
/// planes added, the sum's square length (`0x93C60E`–`0x93C632`) against the tolerance block's `+0x18`
/// ([`TOL_18`]); a smaller one (two faces back to back: a flat hull) sets the planar flag (`0x93C64A`) and
/// appends the side planes of [`planar_side_planes`] to `planes`. Answers the planar flag. The face array is
/// never empty (`0x93C55C`).
fn opposite_faces(faces: &[Face], hull: &[Edge], verts: &[[f32; 4]], planes: &mut Vec<[f32; 4]>) -> Result<bool, String> {
    if faces.is_empty() {
        return Err(path(0x93C55C));
    }
    let edges: Vec<(u16, u16)> = hull.iter().map(|e| (e.v, e.twin)).collect();
    let mut planar = false;
    for (i, a) in faces.iter().enumerate() {
        for b in &faces[i + 1..] {
            let (a_face, b_face) = (a, b);
            let (a, b) = (a.plane, b.plane);
            let mut f = Fpu::new();
            f.fld(b[0]);
            f.fld_st(0);
            f.fadd(a[0]);
            let s0 = f.fstp();
            f.fld(b[1]);
            f.fld_st(0);
            f.fadd(a[1]);
            let s1 = f.fstp();
            f.fld(b[2]);
            f.fld_st(0);
            f.fadd(a[2]);
            let s2 = f.fstp();
            f.fld(b[3]);
            f.fadd(a[3]);
            let s3 = f.fstp();
            f.fld(s0);
            f.fld(s1);
            f.fld(s2);
            f.fld(s3);
            f.fld_st(2);
            f.fmulp(3);
            f.fld_st(3);
            f.fmulp(4);
            f.fxch(2);
            f.faddp(3);
            f.fmul_st(0);
            f.faddp(2);
            f.fmul_st(0);
            f.faddp(1);
            let l = f.fstp();
            f.fld(l);
            f.fld(fb(TOL_18));
            if !f.fcompp().any(0x41) {
                planar = true;
                planar_side_planes(&b, a_face.e, b_face.e, &edges, verts, planes)?;
            }
        }
    }
    Ok(planar)
}

/// What `0x93C0B0` leaves: the planes array, the face records, and the `&out` plane when the planar flag is set.
type HullPlanes = (Vec<[f32; 4]>, Vec<Face>, Option<[f32; 4]>);

/// `0x93C0B0(&done, block, builder, geometry, &out, &planar, &planes, &faces)`: the planes of the hull
/// (the builder's, edges `+4`, its vertices through `+0` = the geometry's vertex array) and its face
/// records. Called twice with the same hull, vertices and floats: by the validity test `0x943290`
/// (`0x94339F`, `0x93F7C0`'s tolerance block) and by `0x93D620` (`0x93D660`, the block `0x906AD0` builds at
/// `0x906B76`–`0x906BF5`, whose byte 1 is never written). The executed path reads only the blocks'
/// `+8`, `+0x10` and `+0x18`, which the two blocks hold alike; byte 2 only on the planar arm
/// (`0x93D1EB`).
/// 1. Per edge e in order whose index is below next(e)'s and next(next(e))'s (`0x93C0F2`–`0x93C115`):
///    [`face_plane`] of the vertices of e, next(e) and next(next(e)), appended to the planes
///    (`0x93C11B`–`0x93C156`), and the [`Face`] record (`0x93C4EC`–`0x93C531`).
/// 2. [`opposite_faces`] (`0x93C54D`–`0x93C911`): the planar flag starts 0 (`0x93C555`); two faces back to
///    back set it and append their side planes. Flag set (`0x93C91D`): [`planar_normal`] of the geometry's
///    first three vertices is the `&out` plane (`0x93C917`–`0x93CA9B`).
/// 3. Twice (`0x93CA9E`–`0x93CAD4`, `0x93D262`–`0x93D292`): the planes sorted by [`less_xyz`] with the
///    quicksort `0x936AF0` and welded ([`weld`], tolerance [`TOL_10`]; on x, y and z: of a run of faces in
///    one plane the first in sorted order stays, with its own w). Fewer than two planes after the first
///    weld (`0x93CAE7`) take a path no input takes.
fn planes(hull: &[Edge], verts: &[[f32; 4]], t8: f32) -> Result<HullPlanes, String> {
    if hull.is_empty() {
        return Err(path(0x93C0DD));
    }
    let mut planes = Vec::new();
    let mut faces = Vec::new();
    for (i, e) in hull.iter().enumerate() {
        let n = e.next as usize;
        if i >= n {
            continue;
        }
        let nn = hull[n].next as usize;
        if i >= nn {
            continue;
        }
        let tri = [e.v, hull[n].v, hull[nn].v];
        let plane = face_plane(&verts[tri[0] as usize], &verts[tri[1] as usize], &verts[tri[2] as usize], t8)?;
        planes.push(plane);
        faces.push(Face { plane, v: order3(tri), e: order3_edges(tri, [i, n, nn]) });
    }
    let planar = if opposite_faces(&faces, hull, verts, &mut planes)? {
        match verts {
            [v0, v1, v2, ..] => Some(planar_normal(v0, v1, v2)?),
            _ => return Err(path(0x93C917)),
        }
    } else {
        None
    };
    if planes.len() <= 1 {
        return Err(path(0x93CAA7));
    }
    let tolerance = fb(TOL_10);
    sort_and_weld(&mut planes, tolerance);
    if planes.len() < 2 {
        return Err(path(0x93CAE7));
    }
    sort_and_weld(&mut planes, tolerance);
    Ok((planes, faces, planar))
}

/// `0x942DD0(&ok, &points, geometry, &planes, tolerance)`: every point and then every geometry vertex
/// p has the f32 n·p + w below `tolerance` for every plane (`fcomp`, `test ah, 5`, `jp`:
/// `0x942E25`–`0x942E4B`, `0x942E87`–`0x942EB4`); the first that does not fails the test (`0x942E51`,
/// `0x942EBA`).
fn inside(points: &[[f32; 4]], verts: &[[f32; 4]], planes: &[[f32; 4]], tolerance: f32) -> Result<(), u32> {
    let mut f = Fpu::new();
    f.fld(tolerance);
    for pl in planes {
        for p in points {
            f.fld(p[1]);
            f.fmul(pl[1]);
            f.fld(p[0]);
            f.fmul(pl[0]);
            f.faddp(1);
            f.fld(p[2]);
            f.fmul(pl[2]);
            f.faddp(1);
            f.fadd(pl[3]);
            let d = f.fstp();
            f.fld(d);
            if f.fcomp_st(1).even(0x5) {
                return Err(0x942E51);
            }
        }
        for v in verts {
            f.fld(v[1]);
            f.fmul(pl[1]);
            f.fld(pl[0]);
            f.fmul(v[0]);
            f.faddp(1);
            f.fld(v[2]);
            f.fmul(pl[2]);
            f.faddp(1);
            f.fadd(pl[3]);
            let d = f.fstp();
            f.fld(d);
            if f.fcomp_st(1).even(0x5) {
                return Err(0x942EBA);
            }
        }
    }
    Ok(())
}

/// `0x942D00(&ok, a, b, &e01, &e02, &e12)`: the edges of face a (vertices a0 < a1 < a2, [`order3`]) that
/// face b shares, each marked; an edge marked twice fails the test (`0x942D51`, `0x942D6E`, `0x942D8A`,
/// `0x942D9D`, `0x942DC0`). a0–a1: a0 = b0 and a1 is b1 or b2 (`0x942D3D`–`0x942D45`), or a0 = b1 and
/// a1 = b2 (`0x942D79`–`0x942D7F`); a0–a2: a0 = b0 and a2 is b1 or b2 (`0x942D5C`–`0x942D62`), or a0 = b1
/// and a2 = b2 (`0x942D90`); a1–a2: a1 = b0 and a2 is b1 or b2, or a1 = b1 and a2 = b2
/// (`0x942DA3`–`0x942DB5`).
fn shared_edges(a: [u16; 3], b: [u16; 3], seen: &mut [bool; 3]) -> Result<(), u32> {
    match mark_shared(a, b, seen) {
        Some(twice) => Err(twice),
        None => Ok(()),
    }
}

/// `0x942D00` whole: marks every edge of a that b shares in `seen` (an edge already marked clears the
/// function's ok byte at the address in the answer, and is marked again) and answers the address of the first
/// such clear, if any ([`shared_edges`] makes it an error; [`planar_valid`] ignores the ok byte `0x942D00` writes).
fn mark_shared(a: [u16; 3], b: [u16; 3], seen: &mut [bool; 3]) -> Option<u32> {
    let mut first = None;
    let mut mark = |k: usize, twice: u32| {
        if seen[k] && first.is_none() {
            first = Some(twice);
        }
        seen[k] = true;
    };
    if a[0] == b[0] {
        if a[1] == b[1] || a[1] == b[2] {
            mark(0, 0x942D51);
        }
        if a[2] == b[1] || a[2] == b[2] {
            mark(1, 0x942D6E);
        }
    }
    if a[0] == b[1] {
        if a[1] == b[2] {
            mark(0, 0x942D8A);
        }
        if a[2] == b[2] {
            mark(1, 0x942D9D);
        }
    }
    if (a[1] == b[0] && (a[2] == b[1] || a[2] == b[2])) || (a[1] == b[1] && a[2] == b[2]) {
        mark(2, 0x942DC0);
    }
    first
}

/// The validity test of a flat hull `0x942EF0(&ok, &points, builder, geometry, &planes, &faces, tolerance)`
/// (called at `0x9433CC` when `0x93C0B0` set the planar flag): ok starts as [`inside`] (`0x942F19`, the same
/// call as `0x942FE0`'s first step); then per face i (`0x942F40`–`0x942FC2`) the edges of its record that every
/// other face j shares are marked ([`mark_shared`], `0x942F80`; the ok byte `0x942D00` writes is a local nothing
/// reads), and ok becomes ok and all three edges marked (`0x942F96`–`0x942FB4`, stored `0x942FC0`). The test
/// does not count faces, edges and vertices. An empty face array leaves ok as [`inside`] gave it (`0x942F34`).
fn planar_valid(points: &[[f32; 4]], verts: &[[f32; 4]], planes: &[[f32; 4]], faces: &[Face], tolerance: f32) -> bool {
    let mut ok = inside(points, verts, planes, tolerance).is_ok();
    for (i, a) in faces.iter().enumerate() {
        let mut seen = [false; 3];
        for (j, b) in faces.iter().enumerate() {
            if j != i {
                mark_shared(a.v, b.v, &mut seen);
            }
        }
        ok = ok && seen.iter().all(|&s| s);
    }
    ok
}

/// The validity test `0x943290(&ok, block, &points, n, builder, geometry)` (`0x93F955`): `None` when it passes,
/// else the address of the test that refuses the hull. It tests a copy of `points` (`0x9432E0`–`0x94333F`). With
/// the block's byte 1 set, the geometry's vertices and then the copy are each moved into their own unit box
/// ([`normalize`], `0x943355`, `0x94336C`) and both moved back afterwards ([`restore`], `0x94340D`, `0x943424`),
/// which leaves the geometry's vertices as that round trip rounds them.
fn validity(points: &[[f32; 4]], hull: &[Edge], verts: &mut [[f32; 4]], blk: Block) -> Result<Option<u32>, String> {
    if points.is_empty() {
        return Err(path(0x9432DE));
    }
    let mut copy: Vec<[f32; 4]> = points.iter().map(|p| core::array::from_fn(|k| st(ld(p[k])))).collect();
    let frames = if blk.normalize { Some((normalize(verts)?, normalize(&mut copy)?)) } else { None };
    let verdict = refusal(&copy, hull, verts, blk.t8)?;
    if let Some(((extent, center), (copy_extent, copy_center))) = frames {
        restore(verts, extent, center);
        restore(&mut copy, copy_extent, copy_center);
    }
    Ok(verdict)
}

/// The test itself: [`planes`] into its own arrays (`0x94339F`); with the planar flag set (`0x9433B4`) the answer
/// is [`planar_valid`] (`0x9433CC`); otherwise `0x942FE0(&ok, &points, builder, geometry, &planes, &faces, block
/// +0x14)`:
/// 1. [`inside`] with [`TOL_14`] (`0x94300A`).
/// 2. Per face: its three vertices differ (`0x943046`–`0x94305A`); per other face, not the same three
///    vertices (`0x9430A9`–`0x9430D1`; the same three take `0x9430D7`, which no input does) and
///    [`shared_edges`] (`0x9431D9`); then all three of its edges shared (`0x94320A`–`0x943222`).
/// 3. Euler: faces − edges / 2 (`cdq`, `sar`) + vertices − 2 = 0 (`0x943244`–`0x943267`); two or fewer
///    vertices skip it (`0x94324D`, a path no input takes).
fn refusal(points: &[[f32; 4]], hull: &[Edge], verts: &[[f32; 4]], t8: f32) -> Result<Option<u32>, String> {
    let (planes, faces, planar) = planes(hull, verts, t8)?;
    if planar.is_some() {
        return Ok((!planar_valid(points, verts, &planes, &faces, fb(TOL_14))).then_some(0x9433CC));
    }
    if let Err(at) = inside(points, verts, &planes, fb(TOL_14)) {
        return Ok(Some(at));
    }
    for (i, a) in faces.iter().enumerate() {
        if a.v[0] == a.v[1] || a.v[1] == a.v[2] {
            return Ok(Some(0x943060));
        }
        let mut seen = [false; 3];
        for (j, b) in faces.iter().enumerate() {
            if j == i {
                continue;
            }
            if a.v == b.v {
                return Err(path(0x9430D7));
            }
            if let Err(at) = shared_edges(a.v, b.v, &mut seen) {
                return Ok(Some(at));
            }
        }
        if !seen.iter().all(|&s| s) {
            return Ok(Some(0x943228));
        }
    }
    if verts.len() <= 2 {
        return Err(path(0x94327A));
    }
    if faces.len() as i32 - hull.len() as i32 / 2 + verts.len() as i32 - 2 != 0 {
        return Ok(Some(0x943276));
    }
    Ok(None)
}

/// `0x93D550(builder, geometry)`: per edge e in order whose index is below next(e)'s and
/// next(next(e))'s (`0x93D57B`–`0x93D58E`), the triangle (v(e), v(next(next(e))), v(next(e))) appended to
/// the geometry's triangles (`+0xC`, 12 bytes each, `0x93D5DD`–`0x93D5FD`).
fn triangles(hull: &[Edge]) -> Result<Vec<[u32; 3]>, String> {
    if hull.is_empty() {
        return Err(path(0x93D565));
    }
    let mut out = Vec::new();
    for (i, e) in hull.iter().enumerate() {
        let n = e.next as usize;
        if i >= n {
            continue;
        }
        let nn = hull[n].next as usize;
        if i >= nn {
            continue;
        }
        out.push([u32::from(e.v), u32::from(hull[nn].v), u32::from(hull[n].v)]);
    }
    Ok(out)
}

/// What createConvexGeometry `0x906AD0` leaves: the geometry's vertices (`+0`) and triangles (`+0xC`,
/// [`triangles`]), and the planes (its third argument). The shape ctor reads the vertices and planes; the
/// inertia computer `0x948370` the vertices and triangles.
pub(super) struct ConvexGeometry {
    pub(super) vertices: Vec<[f32; 4]>,
    pub(super) triangles: Vec<[u32; 3]>,
    pub(super) planes: Vec<[f32; 4]>,
}

/// What [`checked_hull`] leaves: the geometry's vertices, the builder's edges and how many retries it took.
type CheckedHull = (Vec<[f32; 4]>, Vec<Edge>, usize);

/// The hull `0x93F7C0` leaves.
///
/// First [`geometry_hull`] on [`sorted_points`] and [`validity`] on those. When that refuses it (and the mode is
/// not 2, `0x93FAC3`; the callers push 1), up to three retries from the caller's own points (`[ebp+8]`,
/// `[ebp+0xC]`), each with the block changed further ([`BLOCK_RETRY`], [`BLOCK_RETRY_2`], [`BLOCK_RETRY_3`],
/// `0x93FADF`–`0x93FB78`) and each tested; the third is kept whatever its test says (`0x93FB7D`).
fn checked_hull(points: &[[f32; 4]]) -> Result<CheckedHull, String> {
    let sorted = sorted_points(points);
    let (mut v, mut h, _) = geometry_hull(&sorted, BLOCK)?;
    let mut retries = 0;
    if validity(&sorted, &h, &mut v, BLOCK)?.is_some() {
        for blk in [BLOCK_RETRY, BLOCK_RETRY_2, BLOCK_RETRY_3] {
            (v, h, _) = geometry_hull(points, blk)?;
            retries += 1;
            if validity(points, &h, &mut v, blk)?.is_none() {
                break;
            }
        }
    }
    Ok((v, h, retries))
}

/// createConvexGeometry `0x906AD0` on `points`: `0x905C00` → `0x93F7C0` ([`checked_hull`]), then
/// [`triangles`] (`0x906B43`) and `0x93D620` (`0x906BF9`: [`planes`] into the third argument with its own
/// block; its face records are freed).
pub(super) fn convex_geometry(points: &[[f32; 4]]) -> Result<ConvexGeometry, String> {
    let (v, h, _) = checked_hull(points)?;
    let triangles = triangles(&h)?;
    let (planes, _, _) = planes(&h, &v, BLOCK.t8)?;
    Ok(ConvexGeometry { vertices: v, triangles, planes })
}

// ---------------------------------------------------------------------------------------------------------
// The hkpConvexVerticesShape ctor 0x8BBAF0
// ---------------------------------------------------------------------------------------------------------

/// `0x8CFC30(&vertices, n, stride, &out)`: the box of the vertices, min (`out+0`) and max (`out+0x10`).
/// It starts at the first vertex (min `[esp+0x10]`.., max `[esp+0x20]`..; min y and z ride on the x87
/// stack); per later vertex p (`0x8CFC8B`–`0x8CFD5C`) a min lane takes p's when p's is not above it
/// (`fcom`, `test ah, 0x41`, `je`: below, equal or unordered), a max lane when it is not above p's. No
/// count below two (`0x8CFC77`) is not reproduced: the exe's y and z lanes then read an empty x87 stack, and no car
/// input has one. A vertex whose x is below the running max x leaves the max x as it is (`0x8CFD1A` pops and goes on).
///
/// The w lanes: the min's w (`[esp+0x1c]`, `0x8CFC6F`) and the vertices' w (`[esp+0x3c]`, `0x8CFC80`; only
/// x, y and z are copied, `0x8CFC8B`–`0x8CFC9B`) are stack the function never writes, read in retail
/// (uninitialised); they meet only each other (`0x8CFCF0`–`0x8CFD03`, `0x8CFD46`–`0x8CFD53`) and the min's
/// and max's w slots, and the output's w lanes are both the `fldz` of `0x8CFD76` (`0x8CFD78`, `0x8CFD90`).
/// So no output depends on them; the port does not model those compares, and both w lanes are 0 (retail
/// defect catalog #47).
fn aabb(v: &[[f32; 4]]) -> Result<([f32; 4], [f32; 4]), String> {
    if v.len() <= 1 {
        return Err(path(0x8CFC77));
    }
    let mut f = Fpu::new();
    let mut min = [v[0][0], v[0][1], v[0][2]];
    let mut max = min;
    // 0x8CFC57: min y and z on the stack (st1, st0 at the loop's start), with the vertices' w under them
    f.fld(min[1]);
    f.fld(min[2]);
    for p in &v[1..] {
        if compare(ld(p[0]), ld(min[0])).any(0x41) {
            min[0] = p[0];
        }
        if compare(ld(p[1]), f.g(1)).any(0x41) {
            f.s(1, ld(p[1]));
            min[1] = p[1];
        }
        if compare(ld(p[2]), f.g(0)).any(0x41) {
            f.s(0, ld(p[2]));
            min[2] = p[2];
        }
        // 0x8CFD05..0x8CFD1A: the max x takes p's when the max is not above it; otherwise `FSTP ST2` pops and the
        // function goes on (no error)
        if compare(ld(max[0]), ld(p[0])).any(0x41) {
            max[0] = p[0];
        }
        if compare(ld(max[1]), ld(p[1])).any(0x41) {
            max[1] = p[1];
        }
        if compare(ld(max[2]), ld(p[2])).any(0x41) {
            max[2] = p[2];
        }
    }
    // 0x8CFD64: min y and z from the stack
    let z = f.fstp();
    let y = f.fstp();
    Ok(([min[0], y, z, 0.0], [max[0], max[1], max[2], 0.0]))
}

/// The ctor `0x8BBAF0(ecx = the shape; &{vertices, n, 0x10}, &planes, radius)`: radius `+0x10`
/// (`0x8BBB00`), vtable `0xB578FC`; the planes copied to `+0x50` (`fld`/`fstp` per lane, four planes at a
/// time `0x8BBBD2`–`0x8BBC3C`, then one at a time `0x8BBC60`–`0x8BBC82`; no input has fewer than four,
/// `0x8BBBA6`); then `0x8BB460(vertices, stride, n)`:
/// - numVertices `+0x4C` = n; the blocks `+0x40` ((n + 3) / 4 of them, `0x8BB46D`–`0x8BB48A`): vertex i to
///   block i / 4, lane i % 4 of X, Y and Z, four vertices at a time (`0x8BB4CB`–`0x8BB58D`). Every input's
///   count is a multiple of four, so the single-vertex loop (`0x8BB59B`) and the fill of the last block's
///   unused lanes (`0x8BB5E8`, `0x8BB6B5`) do not run: errors.
/// - [`aabb`] (`0x8BB6F8`); aabbCenter `+0x30` = f32(max + min) · 0.5 (`qword [0xBEA940]`) and
///   aabbHalfExtents `+0x20` = f32(max − min) · 0.5, each lane stored as a float before and after
///   (`0x8BB6FD`–`0x8BB7A7`).
///
/// The arrays' growth and free arms (`0x8BB49D`, `0x8BBB42`, `0x8BBB46`) depend only on the shape being
/// new (capacity 0, not owned).
fn convex_vertices(vertices: &[[f32; 4]], planes: &[[f32; 4]], radius: f32) -> Result<ConvexVerticesShape, String> {
    if planes.len() < 4 {
        return Err(path(0x8BBBA6));
    }
    let n = vertices.len();
    if n < 4 {
        return Err(path(0x8BB4C2));
    }
    if !n.is_multiple_of(4) {
        return Err(path(0x8BB59B));
    }
    let mut rotated_vertices = vec![[[0.0f32; 4]; 3]; n / 4];
    for (i, p) in vertices.iter().enumerate() {
        for k in 0..3 {
            rotated_vertices[i / 4][k][i % 4] = p[k];
        }
    }
    let (min, max) = aabb(vertices)?;
    let mut f = Fpu::new();
    let mut c = [0.0f32; 4];
    let mut h = [0.0f32; 4];
    for k in 0..3 {
        f.fld(max[k]);
        f.fld_st(0);
        f.fld(min[k]);
        f.fld_st(0);
        f.faddp(2);
        f.fxch(1);
        c[k] = f.fstp();
    }
    f.fld(max[3]);
    f.fadd(min[3]);
    c[3] = f.fstp();
    // 0x8BB744
    f.fld(c[0]);
    f.fldq(0.5);
    f.fmul_to(1);
    f.fxch(1);
    c[0] = f.fstp();
    for ck in &mut c[1..] {
        f.fld(*ck);
        f.fmul_st(1);
        *ck = f.fstp();
    }
    // 0x8BB76C
    f.fxch(6);
    f.fsubrp(5);
    f.fxch(4);
    h[0] = f.fstp();
    f.fxch(2);
    f.fsubrp(1);
    h[1] = f.fstp();
    f.fsubrp(1);
    h[2] = f.fstp();
    f.fld(max[3]);
    f.fsub(min[3]);
    h[3] = f.fstp();
    for hk in &mut h[..3] {
        f.fld(*hk);
        f.fmul_st(1);
        *hk = f.fstp();
    }
    f.fmul(h[3]);
    h[3] = f.fstp();
    Ok(ConvexVerticesShape { radius, aabb_half_extents: h, aabb_center: c, rotated_vertices, num_vertices: n as i32, plane_equations: planes.to_vec() })
}

/// The `hkpConvexVerticesShape` with convex radius `radius` that createConvexGeometry `0x906AD0` and the
/// ctor `0x8BBAF0` build from `points` (the P2b hull `0x4363A0`'s call, `0x436B8D`–`0x436BE5`): the ctor
/// ([`convex_vertices`]) on the geometry's vertices and the planes ([`convex_geometry`]); the triangles
/// are freed unread (`0x436BEA` on).
pub fn convex_vertices_shape(points: &[[f32; 4]], radius: f32) -> Result<ConvexVerticesShape, String> {
    let g = convex_geometry(points)?;
    convex_vertices(&g.vertices, &g.planes, radius)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table of `vehicle_bodies/gate/car_hull_builder.py` (notes repo): its rows by column name.
    fn table(text: &str) -> Vec<std::collections::HashMap<String, String>> {
        let mut lines = text.lines().filter(|l| !l.starts_with('#'));
        let head: Vec<&str> = lines.next().expect("a header").split('\t').collect();
        lines.map(|l| head.iter().map(|h| h.to_string()).zip(l.split('\t').map(str::to_string)).collect()).collect()
    }

    /// `x,y,z,w;…` hex words.
    fn vec4s(s: &str) -> Vec<[f32; 4]> {
        s.split(';')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let w: Vec<f32> = p.split(',').map(|h| f32::from_bits(u32::from_str_radix(h, 16).expect("a hex word"))).collect();
                [w[0], w[1], w[2], w[3]]
            })
            .collect()
    }

    fn bits(v: &[[f32; 4]]) -> Vec<[u32; 4]> {
        v.iter().map(|p| p.map(f32::to_bits)).collect()
    }

    /// The `builds` column: per [`build`] call in return order, `lo-hi:` and its edges
    /// `vertex,twin,next,flags|…` (hex u16).
    fn builds(s: &str) -> Vec<(i32, i32, Vec<Edge>)> {
        s.split(';')
            .map(|b| {
                let (range, edges) = b.split_once(':').expect("lo-hi:edges");
                let (lo, hi) = range.split_once('-').expect("lo-hi");
                let edges = edges
                    .split('|')
                    .map(|e| {
                        let w: Vec<u16> = e.split(',').map(|h| u16::from_str_radix(h, 16).expect("a hex u16")).collect();
                        Edge { v: w[0], twin: w[1], next: w[2], flags: w[3] }
                    })
                    .collect();
                (lo.parse().expect("lo"), hi.parse().expect("hi"), edges)
            })
            .collect()
    }

    /// The emulator tables: the 73 `UseIkarugaShape` car templates (points from `mercs2_probe
    /// car-hull-points`), the 19 cars of the mid-mission capture and the 3 of the flying-winch one (points
    /// from `car_hull.py`), and two rows made to weld: the mid-mission car `0x000D4ECE`'s points with copies
    /// and moves within the weld tolerance added (no car's points weld).
    fn rows() -> Vec<(&'static str, std::collections::HashMap<String, String>)> {
        let mut out = Vec::new();
        for (name, text) in [
            ("templates", include_str!("gate_data/convex_geometry/car_hull_builder_templates.tsv")),
            ("MM", include_str!("gate_data/convex_geometry/car_hull_builder_MM.tsv")),
            ("WI", include_str!("gate_data/convex_geometry/car_hull_builder_WI.tsv")),
            ("weld", include_str!("gate_data/convex_geometry/car_hull_builder_weld.tsv")),
        ] {
            for r in table(text) {
                out.push((name, r));
            }
        }
        out
    }

    /// The front stage, bit for bit: the exe's own `0x906AD0` run in the emulator on each row's points
    /// gives, at the first entry of the hull builder `0x93F190`, the vertex array `welded`; the port's
    /// [`welded_points`] gives the same on all 97 rows. No car's 16 points weld; the two weld rows drop 9
    /// and 7 (the weld's merge arm, runs of up to six). Negative control: a sort on x alone (the prisms'
    /// points come in x ties) leaves another order on every row.
    #[test]
    fn the_points_reach_the_hull_builder_sorted_and_welded_as_the_exe_leaves_them() {
        let rows = rows();
        assert_eq!(rows.len(), 97, "rows: 73 templates, 19 + 3 captured cars, 2 weld rows");
        let mut welded_away = std::collections::BTreeMap::new();
        for (name, r) in &rows {
            let points = vec4s(&r["points"]);
            let want = vec4s(&r["welded"]);
            let got = welded_points(&points);
            assert_eq!(bits(&got), bits(&want), "{name} {}: the welded vertices", r["key"]);
            *welded_away.entry(*name).or_insert(0) += points.len() - got.len();
            let mut control = points.clone();
            let hi = control.len() as i32 - 1;
            hoare_quicksort(&mut control, &|a: &[f32; 4], b: &[f32; 4]| a[0] < b[0], 0, hi);
            weld(f32::from_bits(WELD_TOLERANCE), &mut control);
            for p in &mut control {
                p[3] = 0.0;
            }
            assert_ne!(bits(&control), bits(&want), "{name} {}: the negative control (a sort on x alone)", r["key"]);
        }
        assert_eq!(welded_away.into_iter().collect::<Vec<_>>(), [("MM", 0), ("WI", 0), ("templates", 0), ("weld", 16)], "points welded away, by table");
    }

    /// An edge list against the exe's: vertex, twin and next of every edge, and the flag word of every
    /// kept edge (the port's 1 and 2, [`keep`]). The port holds 0 where the exe leaves the word unwritten
    /// (the base hulls' and `0x93D6A0`'s added edges, see [`Edge`]), which in the emulator's table is
    /// whatever the storage held: never-written memory (`car_hull_builder.py --poison=0xA5` changes 11908
    /// such words over the 97 rows and no kept edge's) or a stale flag of an earlier hull in the same
    /// stack slot.
    fn same_edges(got: &[Edge], want: &[Edge]) -> bool {
        got.len() == want.len()
            && got.iter().zip(want).all(|(g, w)| g.v == w.v && g.twin == w.twin && g.next == w.next && (g.flags == 0 || g.flags == w.flags))
    }

    /// The hull builder's first pass, bit for bit, on all 97 rows: every call of `0x93F190` inside its
    /// first top-level call (the exe's, recorded at each return by `car_hull_builder.py`: 8 two-point base
    /// hulls and 7 merges on a 16-point row) holds the same edges as the port's [`build`] call for the same
    /// range, in the same order. Each merge is also run alone on the exe's own children, so a merge is
    /// gated on its own inputs. Negative control: the merge with its two children swapped runs through and
    /// gives other edges on every merge of every row (679 compared, none stops).
    #[test]
    fn the_hull_builder_merges_the_halves_as_the_exe_does() {
        let mut calls = 0;
        let mut merges = 0;
        let (mut swapped_ok, mut swapped_err) = (0, 0);
        for (name, r) in &rows() {
            let v = vec4s(&r["welded"]);
            let want = builds(&r["builds"]);
            let (h, trace) = hull(&mut v.clone(), BLOCK).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
            let got = trace.builds;
            assert_eq!(got.len(), want.len(), "{name} {}: the calls of 0x93F190", r["key"]);
            for (k, ((gl, gh, ge), (wl, wh, we))) in got.iter().zip(&want).enumerate() {
                assert_eq!((gl, gh), (wl, wh), "{name} {} call {k}: the range", r["key"]);
                assert!(same_edges(ge, we), "{name} {} call {k} ({gl}-{gh}): the edges\n port {ge:?}\n exe  {we:?}", r["key"]);
                calls += 1;
            }
            assert!(same_edges(&h, &want.last().expect("a call").2));
            // each merge on the exe's own children: the two calls returned last before it whose ranges
            // split its own
            for (k, (lo, hi, out)) in want.iter().enumerate() {
                if hi - lo < 3 {
                    continue;
                }
                let mid = (lo + hi) / 2;
                let left = &want[..k].iter().rev().find(|c| c.0 == *lo && c.1 == mid).expect("the left child").2;
                let right = &want[..k].iter().rev().find(|c| c.0 == mid + 1 && c.1 == *hi).expect("the right child").2;
                let m = merge(&v, left, right, BLOCK, &mut Vec::new()).unwrap_or_else(|e| panic!("{name} {} merge {lo}-{hi}: {e}", r["key"]));
                assert!(same_edges(&m, out), "{name} {} merge {lo}-{hi} on the exe's children", r["key"]);
                match merge(&v, right, left, BLOCK, &mut Vec::new()) {
                    Ok(swapped) => {
                        assert!(!same_edges(&swapped, out), "{name} {} merge {lo}-{hi}: the negative control (children swapped)", r["key"]);
                        swapped_ok += 1;
                    }
                    Err(_) => swapped_err += 1,
                }
                merges += 1;
            }
        }
        assert_eq!((calls, merges, swapped_ok, swapped_err), (97 * 15, 97 * 7, 97 * 7, 0), "calls of 0x93F190 and merges gated; swapped controls compared and stopped");
    }

    /// The merges' x87 values, bit for bit, on the 24 captured-car and weld rows: per merge of the first
    /// pass and per wrap entry in order, the face normal `0x93DCA0` gets and both sides' candidates (edge,
    /// key) as `0x939ED0` gets them, from `car_hull_builder.py --keys` (the keys of `0x938140`, re-keyed by
    /// `0x939B10` on ties and halved by `0x93DCA0`). The 73 templates are gated on their edges only (the
    /// tables would pass 1 MB).
    #[test]
    fn the_merges_normals_and_candidate_keys_are_the_exes() {
        let mut entries = 0;
        let mut keyed = 0;
        for (name, text, keys) in [
            ("MM", include_str!("gate_data/convex_geometry/car_hull_builder_MM.tsv"), include_str!("gate_data/convex_geometry/car_hull_builder_keys_MM.tsv")),
            ("WI", include_str!("gate_data/convex_geometry/car_hull_builder_WI.tsv"), include_str!("gate_data/convex_geometry/car_hull_builder_keys_WI.tsv")),
            ("weld", include_str!("gate_data/convex_geometry/car_hull_builder_weld.tsv"), include_str!("gate_data/convex_geometry/car_hull_builder_keys_weld.tsv")),
        ] {
            let main = table(text);
            let keys = table(keys);
            assert_eq!(main.len(), keys.len(), "{name}: rows");
            for (r, k) in main.iter().zip(&keys) {
                assert_eq!(r["key"], k["key"], "{name}: the rows' order");
                let (_, trace) = hull(&mut vec4s(&r["welded"]), BLOCK).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
                let want: Vec<Vec<&str>> = k["keys"].split(';').map(|m| m.split('/').collect()).collect();
                assert_eq!(trace.keys.len(), want.len(), "{name} {}: merges", r["key"]);
                for (mi, (got, want)) in trace.keys.iter().zip(&want).enumerate() {
                    assert_eq!(got.len(), want.len(), "{name} {} merge {mi}: wrap entries", r["key"]);
                    for (si, ((n, a, c), w)) in got.iter().zip(want).enumerate() {
                        let mut f = w.split('>');
                        let normal: Vec<u32> = f.next().expect("a normal").split(',').map(|h| u32::from_str_radix(h, 16).expect("hex")).collect();
                        assert_eq!(n.map(f32::to_bits).to_vec(), normal, "{name} {} merge {mi} entry {si}: the normal", r["key"]);
                        for (side, cands) in [("left", a), ("right", c)] {
                            let want: Vec<(usize, u32)> = f
                                .next()
                                .expect("candidates")
                                .split(' ')
                                .filter(|s| !s.is_empty())
                                .map(|s| {
                                    let (e, k) = s.split_once(':').expect("edge:key");
                                    (e.parse().expect("edge"), u32::from_str_radix(k, 16).expect("hex"))
                                })
                                .collect();
                            let got: Vec<(usize, u32)> = cands.iter().map(|x| (x.e, x.key.to_bits())).collect();
                            assert_eq!(got, want, "{name} {} merge {mi} entry {si}: the {side} candidates", r["key"]);
                            keyed += got.len();
                        }
                        entries += 1;
                    }
                }
            }
        }
        assert_eq!((entries, keyed), (2889, 16850), "wrap entries and candidate keys gated");
    }

    /// `0x93F630`'s loop, bit for bit, on all 97 rows: the geometry's vertices as the loop leaves them
    /// (`geo_vertices`; `car_hull_builder.py` checks at `0x93F939` that nothing after the loop changes
    /// them) are [`hull_loop`]'s. The second pass: on the 5 template rows whose first [`reduce`] drops
    /// vertices (16 to 8), its entry vertices and every call of `0x93F190` in it are the exe's (the
    /// `--pass2` table); on the other 92 its entry is the first pass's and the emulator exits 1 unless its
    /// calls hold the first pass's edges (vertex, twin, next), so there it is gated against `builds`.
    /// Negative controls: no vertex dropped differs on exactly those 5 rows; the kept vertices in the order
    /// the hull's edges first name them, not in index order, differs on all 97.
    #[test]
    fn the_hull_loop_leaves_the_exes_geometry_vertices() {
        let pass2 = table(include_str!("gate_data/convex_geometry/car_hull_builder_pass2_templates.tsv"));
        let pass2: std::collections::HashMap<&str, &std::collections::HashMap<String, String>> = pass2.iter().map(|r| (r["key"].as_str(), r)).collect();
        let mut dropped = std::collections::BTreeMap::new();
        let (mut own_pass2, mut same_pass2, mut kept_all_differs, mut edge_order_differs) = (0, 0, 0, 0);
        for (name, r) in &rows() {
            let welded = vec4s(&r["welded"]);
            let want = vec4s(&r["geo_vertices"]);
            let mut v = welded.clone();
            let (h, passes) = hull_loop(&mut v, BLOCK).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
            let Ok([(entry1, trace1), (entry2, trace2)]) = <[Pass; 2]>::try_from(passes) else {
                panic!("{name} {}: two passes", r["key"]);
            };
            assert_eq!(bits(&v), bits(&want), "{name} {}: the geometry's vertices", r["key"]);
            assert_eq!(bits(&entry1), bits(&welded), "{name} {}: the first pass's vertices", r["key"]);
            *dropped.entry(*name).or_insert(0) += welded.len() - v.len();
            let (want_entry, want_builds) = match pass2.get(r["key"].as_str()) {
                Some(p) => {
                    own_pass2 += 1;
                    (vec4s(&p["entry"]), builds(&p["builds"]))
                }
                None => {
                    same_pass2 += 1;
                    (welded.clone(), builds(&r["builds"]))
                }
            };
            assert_eq!(bits(&entry2), bits(&want_entry), "{name} {}: the second pass's vertices", r["key"]);
            assert_eq!(trace2.builds.len(), want_builds.len(), "{name} {}: the second pass's calls of 0x93F190", r["key"]);
            for (k, ((gl, gh, ge), (wl, wh, we))) in trace2.builds.iter().zip(&want_builds).enumerate() {
                assert_eq!((gl, gh), (wl, wh), "{name} {} second pass call {k}: the range", r["key"]);
                assert!(same_edges(ge, we), "{name} {} second pass call {k} ({gl}-{gh}): the edges\n port {ge:?}\n exe  {we:?}", r["key"]);
            }
            // the second pass keeps every vertex on every row, so its renumbering is the identity (the emulator
            // checks the exe's hull at 0x93F763 against its top-level call): the returned hull is that call's
            assert_eq!(v.len(), entry2.len(), "{name} {}: the second pass drops no vertex", r["key"]);
            assert!(same_edges(&h, &want_builds.last().expect("a call").2), "{name} {}: the returned hull", r["key"]);
            assert_eq!(trace1.builds.len(), builds(&r["builds"]).len(), "{name} {}: the first pass's calls", r["key"]);
            // controls: no vertex dropped; the kept vertices in the order the first pass's hull names them
            if bits(&welded) != bits(&want) {
                kept_all_differs += 1;
            }
            let mut order = Vec::new();
            for e in &trace1.builds.last().expect("the top-level call").2 {
                if !order.contains(&e.v) {
                    order.push(e.v);
                }
            }
            let by_edges: Vec<[f32; 4]> = order.iter().map(|&i| welded[i as usize]).collect();
            if bits(&by_edges) != bits(&want) {
                edge_order_differs += 1;
            }
        }
        assert_eq!(dropped.into_iter().collect::<Vec<_>>(), [("MM", 0), ("WI", 0), ("templates", 40), ("weld", 0)], "vertices dropped by 0x93D2B0, by table");
        assert_eq!((own_pass2, same_pass2), (5, 92), "second passes gated on their own table / on the first pass's");
        assert_eq!((kept_all_differs, edge_order_differs), (5, 97), "negative controls: no drop; edge order");
    }

    /// [`reduce`] `0x93D2B0` on the exe's own inputs where it drops vertices, bit for bit: on the 5 template
    /// rows whose first pass drops 8 of 16, the exe's first-pass hull (the last call of `builds`) and the
    /// welded vertices give the hull the exe leaves at `0x93F763` (`renumbered`, every word) and the
    /// vertices its second pass gets (`entry`). Negative control: without the renumbering (step 3) the
    /// edges differ on all 5.
    #[test]
    fn the_hull_is_renumbered_to_the_vertices_it_keeps_as_the_exe_does() {
        let main: std::collections::HashMap<String, std::collections::HashMap<String, String>> =
            table(include_str!("gate_data/convex_geometry/car_hull_builder_templates.tsv")).into_iter().map(|r| (r["key"].clone(), r)).collect();
        let (mut rows, mut control_differs) = (0, 0);
        for p in table(include_str!("gate_data/convex_geometry/car_hull_builder_pass2_templates.tsv")) {
            let r = &main[&p["key"]];
            let hull = builds(&r["builds"]).pop().expect("the top-level call").2;
            let want = builds(&format!("0-0:{}", p["renumbered"])).pop().expect("the hull").2;
            let mut v = vec4s(&r["welded"]);
            let mut h = hull.clone();
            reduce(&mut h, &mut v);
            assert_eq!(h, want, "{}: the hull 0x93D2B0 leaves", p["key"]);
            assert_eq!(bits(&v), bits(&vec4s(&p["entry"])), "{}: the vertices 0x93D2B0 leaves", p["key"]);
            if hull.iter().zip(&want).any(|(a, b)| a.v != b.v) {
                control_differs += 1;
            }
            rows += 1;
        }
        assert_eq!((rows, control_differs), (5, 5), "rows gated; negative control (no renumbering) differs");
    }

    /// The planes `0x93C0B0` as `0x93D620` leaves them in createConvexGeometry's third argument, bit for
    /// bit on all 97 rows (`planes`: 10 planes on a 16-vertex row, 6 on an 8-vertex one, from 28 and 12
    /// faces). The validity test's own call of `0x93C0B0` gets the same hull, vertices and floats, so its
    /// planes are these too. Negative controls: without the two sorts and welds (one plane per face)
    /// differs on all 97; the face's w as f32 arithmetic (n·p0 rounded at each step) differs on 76.
    #[test]
    fn the_planes_are_the_exes() {
        let (mut unwelded_differs, mut f32_differs, mut faces_n) = (0, 0, 0);
        for (name, r) in &rows() {
            let mut v = vec4s(&r["welded"]);
            let (h, _) = hull_loop(&mut v, BLOCK).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
            let (got, faces, _) = planes(&h, &v, BLOCK.t8).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
            let want = vec4s(&r["planes"]);
            assert_eq!(bits(&got), bits(&want), "{name} {}: the planes", r["key"]);
            faces_n += faces.len();
            let unwelded: Vec<[f32; 4]> = faces.iter().map(|x| x.plane).collect();
            if bits(&unwelded) != bits(&want) {
                unwelded_differs += 1;
            }
            let mut by_f32: Vec<[f32; 4]> = faces
                .iter()
                .zip(h.iter().enumerate().filter(|(i, e)| *i < e.next as usize && *i < h[e.next as usize].next as usize))
                .map(|(x, (_, e))| {
                    let p0 = v[e.v as usize];
                    let n = x.plane;
                    [n[0], n[1], n[2], -(n[0] * p0[0] + n[1] * p0[1] + n[2] * p0[2])]
                })
                .collect();
            sort_and_weld(&mut by_f32, fb(TOL_10));
            sort_and_weld(&mut by_f32, fb(TOL_10));
            if bits(&by_f32) != bits(&want) {
                f32_differs += 1;
            }
        }
        assert_eq!(faces_n, 68 * 28 + 5 * 12 + 24 * 28, "faces of the 97 rows");
        assert_eq!(unwelded_differs, 97, "negative control: no sort and weld");
        assert_eq!(f32_differs, 76, "negative control: w in f32 arithmetic");
    }

    /// The triangles `0x93D550` on the hull `0x93F630`'s loop leaves, bit for bit on all 97 rows
    /// (`geo_triangles`, every index). Negative control: (v(e), v(next(e)), v(next(next(e)))), the other
    /// winding, differs on all 97.
    #[test]
    fn the_triangles_are_the_exes() {
        let mut control_differs = 0;
        for (name, r) in &rows() {
            let mut v = vec4s(&r["welded"]);
            let (h, _) = hull_loop(&mut v, BLOCK).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
            let got = triangles(&h).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
            let want: Vec<[u32; 3]> = r["geo_triangles"]
                .split(';')
                .map(|t| {
                    let w: Vec<u32> = t.split(',').map(|x| x.parse().expect("an index")).collect();
                    [w[0], w[1], w[2]]
                })
                .collect();
            assert_eq!(got, want, "{name} {}: the triangles", r["key"]);
            let other: Vec<[u32; 3]> = got.iter().map(|t| [t[0], t[2], t[1]]).collect();
            if other != want {
                control_differs += 1;
            }
        }
        assert_eq!(control_differs, 97, "negative control: the other winding");
    }

    /// The validity test `0x943290` passes on all 97 rows, as the exe's does (`0x93F965` takes one
    /// direction on every row), and createConvexGeometry leaves the exe's geometry and planes. Negative
    /// control: one of `0x93F7C0`'s points moved 0.06 out along the first plane's normal (the test's bound
    /// is 0.05) fails it at `0x942E51` on every row.
    #[test]
    fn the_validity_test_passes_as_the_exes_does() {
        let mut failed = 0;
        for (name, r) in &rows() {
            let points = vec4s(&r["points"]);
            let g = convex_geometry(&points).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
            assert_eq!(bits(&g.vertices), bits(&vec4s(&r["geo_vertices"])), "{name} {}: the geometry's vertices", r["key"]);
            assert_eq!(bits(&g.planes), bits(&vec4s(&r["planes"])), "{name} {}: the planes", r["key"]);
            let mut sorted = sorted_points(&points);
            let mut v = welded_points(&points);
            let (h, _) = hull_loop(&mut v, BLOCK).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
            let n = g.planes[0];
            let far = (0..sorted.len())
                .max_by(|&a, &b| {
                    let d = |p: &[f32; 4]| n[0] * p[0] + n[1] * p[1] + n[2] * p[2];
                    d(&sorted[a]).total_cmp(&d(&sorted[b]))
                })
                .expect("a point");
            for k in 0..3 {
                sorted[far][k] += 0.06 * n[k];
            }
            let at = validity(&sorted, &h, &mut v, BLOCK).expect("the test runs");
            assert_eq!(at, Some(0x942E51), "{name} {}: a point outside a plane", r["key"]);
            failed += 1;
        }
        assert_eq!(failed, 97, "negative control: a point outside");
    }

    /// The `hkpConvexVerticesShape` the ctor `0x8BBAF0` builds (radius `[0xB92B58]` = 0.1, `0x436BD9`),
    /// bit for bit on all 97 rows: radius, aabbHalfExtents, aabbCenter, numVertices, every word of the
    /// vertex blocks and of the planes (`hull_*`, read from the emulator's shape object). Negative
    /// controls: the blocks vertex by vertex (x, y, z, w per vertex, not transposed) differ on all 97;
    /// the centre as min + half (f32) differs on 80.
    #[test]
    fn the_hull_shape_is_the_exes() {
        let (mut by_vertex_differs, mut centre_differs) = (0, 0);
        for (name, r) in &rows() {
            let s = convex_vertices_shape(&vec4s(&r["points"]), fb(0x3DCC_CCCD)).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
            let words = |v: &[f32]| v.iter().map(|x| format!("{:08X}", x.to_bits())).collect::<Vec<_>>().join(",");
            let blocks = |b: &[[[f32; 4]; 3]]| b.iter().map(|k| words(&k.concat())).collect::<Vec<_>>().join(";");
            assert_eq!(words(&[s.radius]), r["hull_radius"], "{name} {}: the radius", r["key"]);
            assert_eq!(words(&s.aabb_half_extents), r["hull_half"], "{name} {}: aabbHalfExtents", r["key"]);
            assert_eq!(words(&s.aabb_center), r["hull_center"], "{name} {}: aabbCenter", r["key"]);
            assert_eq!(s.num_vertices.to_string(), r["hull_nverts"], "{name} {}: numVertices", r["key"]);
            assert_eq!(blocks(&s.rotated_vertices), r["hull_blocks"], "{name} {}: the vertex blocks", r["key"]);
            assert_eq!(s.plane_equations.iter().map(|p| words(p)).collect::<Vec<_>>().join(";"), r["hull_planes"], "{name} {}: the planes", r["key"]);
            let by_vertex: Vec<[[f32; 4]; 3]> = vec4s(&r["geo_vertices"]).chunks(4).map(|c| [c[0], c[1], c[2]]).collect();
            if blocks(&by_vertex) != r["hull_blocks"] {
                by_vertex_differs += 1;
            }
            let (min, _) = aabb(&vec4s(&r["geo_vertices"])).unwrap_or_else(|e| panic!("{name} {}: {e}", r["key"]));
            let c: Vec<f32> = (0..4).map(|k| min[k] + s.aabb_half_extents[k]).collect();
            if words(&c) != r["hull_center"] {
                centre_differs += 1;
            }
        }
        assert_eq!(by_vertex_differs, 97, "negative control: the blocks not transposed");
        assert_eq!(centre_differs, 80, "negative control: the centre as min + half");
    }
}

/// The `fn-vectors` tests of this file's private items: each reads the vectors file `mercs2_probe fn-vectors` wrote
/// for the exe function's spec (`tests/fn_vectors/<va>.yaml`) and feeds every row's inputs to the port's item.
#[cfg(test)]
mod fn_vectors {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe` (PC v1.0), the image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The little-endian word at `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `FUN_009387B0(out, a, b)`: the byte at `out` is 1 when `a.key < b.key`. Spec `tests/fn_vectors/009387b0.yaml`:
    /// the rows' inputs are `""` (out), a (12 bytes, key at +4), b (12 bytes, key at +4); the output is the byte at out.
    /// Every row returned; the rows reach `b > a`, `b == a`, `b < a` and a NaN key.
    #[test]
    fn fn_009387b0_less_key() {
        const VEC: &str = include_str!("../../tests/fn_vectors/009387b0.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x009387b0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let a = Cand { side: Side::L, e: 0, key: f32::from_bits(word(&c.inputs[1], 4)) };
            let b = Cand { side: Side::L, e: 0, key: f32::from_bits(word(&c.inputs[2], 4)) };
            assert_eq!(u8::from(less_key(&a, &b)), c.outputs[0][0], "case {}", c.index);
        }
    }

    /// `FUN_00938740(out, a, b)`: the byte at `out` is 1 when `a` orders before `b` by x, then y, then z (`less_xyz`).
    /// Spec `tests/fn_vectors/00938740.yaml`: a and b are 16-byte buffers, the points' x, y, z at +0, +4, +8. Every
    /// row returned; the explicit cases reach each comparison and each NaN lane, the generated rows the rest.
    #[test]
    fn fn_00938740_less_xyz() {
        const VEC: &str = include_str!("../../tests/fn_vectors/00938740.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00938740"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty());
        let point = |b: &[u8]| -> [f32; 4] { [0, 4, 8, 12].map(|off| f32::from_bits(word(b, off))) };
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let a = point(&c.inputs[1]);
            let b = point(&c.inputs[2]);
            assert_eq!(u8::from(less_xyz(&a, &b)), c.outputs[0][0], "case {}", c.index);
        }
    }

    /// `FUN_00939410(rec)` (vertex order only). Spec `tests/fn_vectors/00939410.yaml`: rec holds three edge pointers at
    /// +16, +20, +24; each points at a record whose u16 at +0 is the vertex. The exe swaps the pointers in rec; the port's
    /// [`order3`] orders the three vertices. This test checks that, after the call, the three pointers are a permutation
    /// of the input ones, rec's other bytes are unchanged, and the vertices they now point at equal `order3` of the inputs.
    /// The pointer identities are not what the port keeps (its [`Face`] holds the vertices), so the function is partial.
    #[test]
    fn fn_00939410_order3_vertices() {
        const VEC: &str = include_str!("../../tests/fn_vectors/00939410.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00939410"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty());
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let rec_in = &c.inputs[0];
            let ptrs_in = [word(rec_in, 16), word(rec_in, 20), word(rec_in, 24)];
            let vals_in = [1, 2, 3].map(|i| u16::from_le_bytes([c.inputs[i][0], c.inputs[i][1]]));
            let rec_out = &c.outputs[0];
            assert_eq!(&rec_out[..16], &rec_in[..16], "case {}: rec's words before the pointers", c.index);
            let ptrs_out = [word(rec_out, 16), word(rec_out, 20), word(rec_out, 24)];
            let mut seen = [false; 3];
            let mut exe_vals = [0u16; 3];
            for (slot, p) in ptrs_out.iter().enumerate() {
                let k = ptrs_in.iter().position(|q| q == p).unwrap_or_else(|| panic!("case {}: pointer not an input", c.index));
                assert!(!seen[k], "case {}: a pointer twice", c.index);
                seen[k] = true;
                exe_vals[slot] = vals_in[k];
            }
            let port = order3(vals_in);
            assert_eq!(port, exe_vals, "case {}", c.index);
        }
    }

    /// `0x942D00(&ok, a, b, &e01, &e02, &e12)`, cdecl. Spec `tests/fn_vectors/00942d00.yaml`: inputs `[0]` ok, `[1]` a and
    /// `[2]` b (each three word pointers at +0x10, +0x14, +0x18 to the vertex indices), `[3]`..`[5]` the edge flags,
    /// `[6]`..`[8]` a's three indices, `[9]`..`[11]` b's. Outputs `[0]` ok, `[1]`..`[3]` the flags. The port's item is
    /// `shared_edges`. When the port passes, the exe's ok is 1 and its flags are the port's; when the port fails, the
    /// exe's ok is 0. The port stops at the first repeated edge, where the exe marks on and clears ok: the flags after a
    /// failure are not compared (no caller reads them: `validity` drops them with the error).
    #[test]
    fn fn_00942d00_shared_edges() {
        const VEC: &str = include_str!("../../tests/fn_vectors/00942d00.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00942d00"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let (mut passes, mut fails) = (0usize, 0usize);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let vert = |i: usize| u16::from_le_bytes([c.inputs[i][0], c.inputs[i][1]]);
            let a = [vert(6), vert(7), vert(8)];
            let b = [vert(9), vert(10), vert(11)];
            let mut seen = [c.inputs[3][0] != 0, c.inputs[4][0] != 0, c.inputs[5][0] != 0];
            let exe_flags = [c.outputs[1][0], c.outputs[2][0], c.outputs[3][0]];
            match shared_edges(a, b, &mut seen) {
                Ok(()) => {
                    passes += 1;
                    assert_eq!(c.outputs[0][0], 1, "case {}: the exe fails where the port passes", c.index);
                    assert_eq!(exe_flags, seen.map(u8::from), "case {}: the edge flags", c.index);
                }
                Err(_) => {
                    fails += 1;
                    assert_eq!(c.outputs[0][0], 0, "case {}: the exe passes where the port fails", c.index);
                }
            }
        }
        println!("0x942D00 rows {}: {passes} passes (flags compared), {fails} fails (flags not compared)", v.cases.len());
        assert!(passes > 0 && fails > 0, "both outcomes are reached: {passes} passes, {fails} fails");
    }

    /// `0x942DD0(&ok, &points, &geometry, &planes, tolerance)`, cdecl. Spec `tests/fn_vectors/00942dd0.yaml`: inputs `[1]`
    /// points, `[2]` geometry, `[3]` planes (each a {base, count} pair; the count is the dword at +4), `[4]` tolerance,
    /// `[5]`..`[7]` the record buffers those bases point at. Output `[0]` the ok byte. The port's `inside` answers Err where
    /// the exe's ok is 0 and Ok where it is 1. EAX (the ok address) is not compared.
    #[test]
    fn fn_00942dd0_inside() {
        const VEC: &str = include_str!("../../tests/fn_vectors/00942dd0.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00942dd0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let records = |buf: &[u8], count: u32| -> Vec<[f32; 4]> {
            (0..count as usize).map(|k| core::array::from_fn(|j| f32::from_bits(word(buf, 16 * k + 4 * j)))).collect()
        };
        let (mut passes, mut fails) = (0usize, 0usize);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let points = records(&c.inputs[5], word(&c.inputs[1], 4));
            let verts = records(&c.inputs[6], word(&c.inputs[2], 4));
            let planes = records(&c.inputs[7], word(&c.inputs[3], 4));
            let tolerance = f32::from_bits(word(&c.inputs[4], 0));
            let got = inside(&points, &verts, &planes, tolerance);
            assert_eq!(c.outputs[0][0], u8::from(got.is_ok()), "case {}: exe and port differ", c.index);
            if got.is_ok() {
                passes += 1;
            } else {
                fails += 1;
            }
        }
        assert!(passes > 0 && fails > 0, "both outcomes are reached: {passes} passes, {fails} fails");
    }

    /// `0x93FD80(items, lo, hi, cmp)`, cdecl: the Hoare quicksort of 8-byte items with the comparator `cmp` (`0x9387B0`,
    /// `less_key`, which compares the f32 at +4). Spec `tests/fn_vectors/0093fd80.yaml`: inputs `[0]` the items, `[1]` lo,
    /// `[2]` hi (inclusive), `[3]` the comparator's address. Output `[0]` the items after the sort. The port's
    /// `hoare_quicksort` sorts the same items with `less_key` on each item's key and must leave the same bytes.
    /// Branches covered by the spec's cases: one and two items, sub-ranges, an all-equal array, and generated orders.
    #[test]
    fn fn_0093fd80_quicksort_8byte() {
        const VEC: &str = include_str!("../../tests/fn_vectors/0093fd80.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0093fd80"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            assert_eq!(word(&c.inputs[3], 0), 0x0093_87B0, "case {}: the comparator is 0x9387B0", c.index);
            let lo = word(&c.inputs[1], 0) as i32;
            let hi = word(&c.inputs[2], 0) as i32;
            let mut items: Vec<[u8; 8]> = c.inputs[0].chunks(8).map(|b| b.try_into().expect("an item is 8 bytes")).collect();
            let key = |b: &[u8; 8]| f32::from_bits(u32::from_le_bytes([b[4], b[5], b[6], b[7]]));
            let cand = |b: &[u8; 8]| Cand { side: Side::L, e: 0, key: key(b) };
            hoare_quicksort(&mut items, &|a: &[u8; 8], b: &[u8; 8]| less_key(&cand(a), &cand(b)), lo, hi);
            assert_eq!(items.concat(), c.outputs[0], "case {} (lo {lo}, hi {hi}): exe and port differ", c.index);
        }
    }

    /// `0x936AF0(points, lo, hi, cmp)`, cdecl: the Hoare quicksort of 16-byte points (x, y, z, w f32) with the comparator
    /// `cmp` (`0x938740`, `less_xyz`: x, then y, then z; w is not compared). Spec `tests/fn_vectors/00936af0.yaml`: inputs
    /// `[0]` the points, `[1]` lo, `[2]` hi (inclusive), `[3]` the comparator's address. Output `[0]` the points after the
    /// sort. The port's `hoare_quicksort` sorts the same points with `less_xyz` and must leave the same bytes, w lanes
    /// included: the all-equal-xyz case shows the order the exchanges leave the w lanes in.
    #[test]
    fn fn_00936af0_quicksort_16byte() {
        const VEC: &str = include_str!("../../tests/fn_vectors/00936af0.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00936af0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            assert_eq!(word(&c.inputs[3], 0), 0x0093_8740, "case {}: the comparator is 0x938740", c.index);
            let lo = word(&c.inputs[1], 0) as i32;
            let hi = word(&c.inputs[2], 0) as i32;
            let mut pts: Vec<[f32; 4]> = c.inputs[0]
                .chunks(16)
                .map(|b| core::array::from_fn(|j| f32::from_bits(u32::from_le_bytes([b[4 * j], b[4 * j + 1], b[4 * j + 2], b[4 * j + 3]]))))
                .collect();
            hoare_quicksort(&mut pts, &less_xyz, lo, hi);
            let got: Vec<u8> = pts.iter().flat_map(|p| p.iter().flat_map(|f| f.to_le_bytes())).collect();
            assert_eq!(got, c.outputs[0], "case {} (lo {lo}, hi {hi}): exe and port differ", c.index);
        }
    }

    /// `0x939220(&left, &right, &entry, &normal)`, cdecl: the first wrap edge (`first_wrap`). Spec
    /// `tests/fn_vectors/00939220.yaml`: inputs `[0]` the left record {vertices, edges, count}, `[1]` the right record (its
    /// edges and count; the vertices are the left's), `[4]` the vertices (8 points), `[5]` the left edges, `[6]` the right
    /// edges (8 bytes each: v, twin, next, flags u16). Outputs `[0]` the 20-byte entry {left edge pointer, right edge
    /// pointer, 0, -1, 0.0}, `[1]` the 16-byte normal. The exe returns normally on every row. Where the start points
    /// differ, the port must return Ok: its wrap is the same edges (the exe's pointers mapped back to indices through the
    /// records' bases), and its normal is the same bits. Where they coincide (a zero-length start normal, the rows with
    /// all vertices at the origin), `0x937E60` takes its branch at 0x937F7E, which the port has unported (no car input
    /// takes it): those rows are counted and not compared, and the test asserts that the port reports exactly that path. The `_CIsqrt` calls run as the game's code (spec `libraries`, `imports`).
    #[test]
    fn fn_00939220_first_wrap() {
        const VEC: &str = include_str!("../../tests/fn_vectors/00939220.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00939220"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let (mut compared, mut unported) = (0usize, 0usize);
        let edges = |buf: &[u8], count: u32| -> Vec<Edge> {
            (0..count as usize)
                .map(|k| {
                    let h = |off: usize| u16::from_le_bytes([buf[8 * k + off], buf[8 * k + off + 1]]);
                    Edge { v: h(0), twin: h(2), next: h(4), flags: h(6) }
                })
                .collect()
        };
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let verts: Vec<[f32; 4]> = c.inputs[4]
                .chunks(16)
                .map(|b| core::array::from_fn(|j| f32::from_bits(u32::from_le_bytes([b[4 * j], b[4 * j + 1], b[4 * j + 2], b[4 * j + 3]]))))
                .collect();
            let l = edges(&c.inputs[5], word(&c.inputs[0], 8));
            let r = edges(&c.inputs[6], word(&c.inputs[1], 8));
            // The start points coincide (a zero-length a − b, the normal's `0x937E60` branch at 0x937F7E): no car input takes
            // it, the port has it unported, and the row's entry and normal are not compared (see the test's doc).
            let coincide = verts[l[0].v as usize] == verts[r[0].v as usize];
            let pr = Pair { verts: &verts, l, r, blk: BLOCK };
            let got = first_wrap(&pr);
            if coincide {
                assert_eq!(got.err(), Some(path(0x937F7E)), "case {}: a zero-length start normal takes the unported branch", c.index);
                unported += 1;
                continue;
            }
            let (w, n) = match got {
                Ok(x) => x,
                Err(e) => panic!("case {}: the exe returns normally and the port fails: {e}", c.index),
            };
            compared += 1;
            let (base_l, base_r) = (word(&c.inputs[0], 4), word(&c.inputs[1], 4));
            assert_eq!(word(&c.outputs[0], 0), base_l + 8 * w.l as u32, "case {}: the left edge", c.index);
            assert_eq!(word(&c.outputs[0], 4), base_r + 8 * w.r as u32, "case {}: the right edge", c.index);
            assert_eq!(word(&c.outputs[0], 8), 0, "case {}: the +8 word", c.index);
            assert_eq!(word(&c.outputs[0], 12), u32::MAX, "case {}: the vertex index is -1", c.index);
            assert_eq!(word(&c.outputs[0], 16), 0.0f32.to_bits(), "case {}: the angle is 0", c.index);
            assert_eq!(w.parent, None, "case {}: the start wrap has no parent", c.index);
            assert_eq!((w.key, w.angle.to_bits()), (u32::MAX, 0), "case {}: the port's start key and angle", c.index);
            for (k, lane) in n.iter().enumerate() {
                assert_eq!(lane.to_bits(), word(&c.outputs[1], 4 * k), "case {}: normal lane {k}", c.index);
            }
        }
        println!("0x939220 rows {}: {compared} compared, {unported} unported (0x937F7E)", v.cases.len());
        assert!(compared > 0 && unported > 0, "both outcomes are reached: {compared} compared, {unported} unported");
    }

    /// `0x8CFC30(&vertices, n, stride, &out)`, cdecl: the box of the vertices (`aabb`), min at +0 and max at +0x10, w
    /// lanes 0. Spec `tests/fn_vectors/008cfc30.yaml`: inputs `[0]` the vertices (six 16-byte points; the first `n` are
    /// read), `[1]` n (2..6), `[2]` the stride (16), output `[0]` the 32-byte box. The rows are unsorted as well as sorted:
    /// on an unsorted row the exe's max-x lane is not updated and the function goes on (0x8CFD1A), and the port must too.
    #[test]
    fn fn_008cfc30_box() {
        const VEC: &str = include_str!("../../tests/fn_vectors/008cfc30.vec");
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x008cfc30"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let n = word(&c.inputs[1], 0) as usize;
            assert_eq!(word(&c.inputs[2], 0), 16, "case {}: the stride is 16", c.index);
            let pts: Vec<[f32; 4]> = c.inputs[0]
                .chunks(16)
                .take(n)
                .map(|b| core::array::from_fn(|j| f32::from_bits(u32::from_le_bytes([b[4 * j], b[4 * j + 1], b[4 * j + 2], b[4 * j + 3]]))))
                .collect();
            let (min, max) = aabb(&pts).unwrap_or_else(|e| panic!("case {}: the port fails where the exe returns: {e}", c.index));
            let got: Vec<u8> = min.iter().chain(max.iter()).flat_map(|f| f.to_le_bytes()).collect();
            assert_eq!(got, c.outputs[0], "case {} (n {n}): exe and port differ", c.index);
        }
    }

    /// `0x905C00(&{points, n, 0x10}, &builder, &geometry, 1)`, cdecl, direct path (stride 0x10, 16-aligned points): the
    /// `0x93F7C0` run on the points. Spec `tests/fn_vectors/00905c00.yaml` (the thread block, the allocator and the SecuROM
    /// slots on: its header). Inputs `[2]` the descriptor (count at +4), `[6]` the points; outputs `[0]` the builder
    /// {vertices pointer, edges data, edges count, capacity}, `[1]` the geometry {vertices data, count, ...}, `[2]` the
    /// builder's edges, `[3]` the geometry's vertices. [`adapter_rows`] compares the port's [`checked_hull`] with them;
    /// this spec's points include z in the hull, so its hulls are not flat.
    #[test]
    fn fn_00905c00_adapter_direct_path() {
        let tally = adapter_rows(include_str!("../../tests/fn_vectors/00905c00.vec"));
        println!("0x905C00 rows: {tally:?}");
        // every point 0 (four rows): no face, so 0x93C0B0 goes to its planes of a degenerate hull (0x93CAE7)
        let unbuilt = std::collections::BTreeMap::from([("0x93C55C".to_string(), 4)]);
        assert_eq!(tally, Tally { compared: [54, 0, 0, 0], unbuilt }, "rows compared by retries, and rows not built by address");
    }

    /// How [`adapter_rows`] ended: the rows compared, by the retries [`checked_hull`] took, and the rows the port
    /// does not build, by the address of the path its error names.
    #[derive(Debug, Default, PartialEq)]
    pub(super) struct Tally {
        pub(super) compared: [usize; 4],
        pub(super) unbuilt: std::collections::BTreeMap<String, usize>,
    }

    /// `0x905C00`'s rows against the port's [`checked_hull`] (`0x93F7C0` with its retries): the hull's edge count and
    /// edges (v, twin, next) and the geometry's vertex count and vertices (four lanes), bit for bit. The edges' flag
    /// word (`+6`) is NOT compared: the exe never writes it on the edges `0x93FF90` and `0x93D6A0` make (see [`Edge`]),
    /// so the retail row holds the stack's leftover (e.g. `0xE868`) where the port holds 0.
    pub(super) fn adapter_rows(text: &str) -> Tally {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00905c00"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let mut tally = Tally::default();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let n = word(&c.inputs[2], 4) as usize;
            assert!(n <= c.inputs[6].len() / 16, "case {}: point count {n:#X}", c.index);
            let pts: Vec<[f32; 4]> = (0..n).map(|k| core::array::from_fn(|j| f32::from_bits(word(&c.inputs[6], 16 * k + 4 * j)))).collect();
            let (verts, hull, retries) = match checked_hull(&pts) {
                Ok(built) => built,
                Err(e) => {
                    let at = e.split_whitespace().find(|w| w.starts_with("0x") && w != &"0x906AD0:").expect("an address").to_string();
                    *tally.unbuilt.entry(at).or_insert(0) += 1;
                    continue;
                }
            };
            tally.compared[retries] += 1;
            assert_eq!(word(&c.outputs[0], 8) as usize, hull.len(), "case {}: the hull's edge count ({retries} retries)", c.index);
            for (k, e) in hull.iter().enumerate() {
                let h = |off: usize| u16::from_le_bytes([c.outputs[2][8 * k + off], c.outputs[2][8 * k + off + 1]]);
                assert_eq!((h(0), h(2), h(4)), (e.v, e.twin, e.next), "case {}: edge {k} ({retries} retries)", c.index);
            }
            assert_eq!(word(&c.outputs[1], 4) as usize, verts.len(), "case {}: the geometry's vertex count ({retries} retries)", c.index);
            for (k, p) in verts.iter().enumerate() {
                for (j, lane) in p.iter().enumerate() {
                    assert_eq!(lane.to_bits(), word(&c.outputs[3], 16 * k + 4 * j), "case {}: vertex {k} lane {j} ({retries} retries)", c.index);
                }
            }
        }
        tally
    }

    /// `0x93DCA0(block, vertices, &normal, key, &entry, &a, &b, &left, &right)`, cdecl, nine stack arguments: the tie break
    /// of the wrap merge ([`tie_break`]). Spec `tests/fn_vectors/0093dca0.yaml` (its header lists the arguments and the
    /// harness trap that left the first spec's ninth argument 0). Inputs `[1]` the vertices, `[2]` the normal, `[3]` the key,
    /// `[4]` the entry {left edge, right edge, parent pointers}, `[6]` a (the address of vertex 1 in the vertices buffer, as
    /// the merge passes it), `[7]` b, `[8]` / `[9]` the left / right list {items, count, capacity}, `[10]` / `[11]` their
    /// items {edge pointer, key}, `[12]` / `[13]` the two hulls' two edges, `[14]` the parent's {word, right edge pointer}.
    /// Outputs `[0]` / `[1]` the left / right items after the call. The edge pointers are the heap objects' addresses of
    /// the spec's layout (`LES`, `RES`: the spec's `int` defaults); the port's edge index is the pointer's offset in its hull
    /// over 8. `a` is vertex 1 (`ia` = 1: the port's alias test of the wrap edge's vertex), so the exe's `q == a` pointer
    /// test takes its alias arm on the rows whose re-key edge's vertex is 1; `b` is a buffer of its own.
    ///
    /// The port answers Err(`0x93DCDC`) where a parent exists and the key's low word is `0xFFFF` and both lists hold one
    /// item: the exe's `jz 0x93DCE9` at `0x93DCDC` skips the parent test and goes on. Those rows are counted and not
    /// compared; the test asserts the port's Err is exactly that path and that nothing else makes it. No wrap of the port's
    /// merge has both a parent and key `0xFFFF` (the start wrap has no parent and key −1; a wrap with a parent has a vertex
    /// index as its key, `advance`). Rows where the port refuses another path (`path(..)`, a re-key branch no car input
    /// takes) are counted and not compared as well.
    #[test]
    fn fn_0093dca0_tie_break() {
        const VEC: &str = include_str!("../../tests/fn_vectors/0093dca0.vec");
        const VERTS: u32 = 0x0E00_0240;
        const LES: u32 = 0x0E00_0C50;
        const RES: u32 = 0x0E00_0D60;
        let v = Vectors::parse(VEC).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0093dca0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let vec4s = |buf: &[u8]| -> Vec<[f32; 4]> { buf.chunks(16).map(|b| core::array::from_fn(|j| f32::from_bits(word(b, 4 * j)))).collect() };
        let edges = |buf: &[u8]| -> Vec<Edge> {
            (0..2)
                .map(|k| {
                    let h = |off: usize| u16::from_le_bytes([buf[8 * k + off], buf[8 * k + off + 1]]);
                    Edge { v: h(0), twin: h(2), next: h(4), flags: h(6) }
                })
                .collect()
        };
        let index = |ptr: u32, base: u32, case: u32| -> usize {
            assert!(ptr == base || ptr == base + 8, "case {case}: edge pointer {ptr:#x} is not an edge of its hull");
            ((ptr - base) / 8) as usize
        };
        let (mut merged, mut left_alone, mut unported_a, mut refused) = (0usize, 0usize, 0usize, 0usize);
        let mut why: Vec<String> = Vec::new();
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let verts = vec4s(&c.inputs[1]);
            let n = vec4s(&c.inputs[2])[0];
            let key = word(&c.inputs[3], 0);
            let (wl, wr, parent) = (word(&c.inputs[4], 0), word(&c.inputs[4], 4), word(&c.inputs[4], 8));
            assert_eq!(word(&c.inputs[6], 0), VERTS + 0x10, "case {}: a is vertex 1 of the vertices buffer", c.index);
            let pb = vec4s(&c.inputs[7])[0];
            let (lcount, rcount) = (word(&c.inputs[8], 4) as usize, word(&c.inputs[9], 4) as usize);
            let pr = Pair { verts: &verts, l: edges(&c.inputs[12]), r: edges(&c.inputs[13]), blk: BLOCK };
            let s = Step { n, key16: key as u16, ia: 1, a: verts[1], b: pb };
            let w = Wrap { l: index(wl, LES, c.index), r: index(wr, RES, c.index), parent: (parent != 0).then_some((0, 0)), key, angle: 0.0 };
            let lists = vec![vec![Wrap { l: 0, r: index(word(&c.inputs[14], 4), RES, c.index), parent: None, key: 0, angle: 0.0 }]];
            let items = |buf: &[u8], count: usize, side: Side, base: u32| -> Vec<Cand> {
                (0..count).map(|k| Cand { side, e: index(word(buf, 8 * k), base, c.index), key: f32::from_bits(word(buf, 8 * k + 4)) }).collect()
            };
            let mut a = items(&c.inputs[10], lcount, Side::L, LES);
            let mut r = items(&c.inputs[11], rcount, Side::R, RES);
            match tie_break(&pr, &s, &w, &lists, &mut a, &mut r) {
                Err(e) if e == path(0x93DCDC) => {
                    assert!(lcount == 1 && rcount == 1 && parent != 0 && key as u16 == 0xFFFF, "case {}: 0x93DCDC on other inputs", c.index);
                    unported_a += 1;
                    continue;
                }
                Err(e) => {
                    assert!(e.contains("is not ported"), "case {}: the port fails on something else: {e}", c.index);
                    if !why.contains(&e) {
                        why.push(e);
                    }
                    refused += 1;
                    continue;
                }
                Ok(()) => {}
            }
            let mut want_l = c.inputs[10].clone();
            let mut want_r = c.inputs[11].clone();
            for (k, it) in a.iter().enumerate() {
                want_l[8 * k + 4..8 * k + 8].copy_from_slice(&it.key.to_bits().to_le_bytes());
            }
            for (k, it) in r.iter().enumerate() {
                want_r[8 * k + 4..8 * k + 8].copy_from_slice(&it.key.to_bits().to_le_bytes());
            }
            assert_eq!(want_l, c.outputs[0], "case {}: the left items", c.index);
            assert_eq!(want_r, c.outputs[1], "case {}: the right items", c.index);
            if want_l == c.inputs[10] && want_r == c.inputs[11] {
                left_alone += 1;
            } else {
                merged += 1;
            }
        }
        println!("0x93DCA0 rows {}: {merged} merged, {left_alone} left alone, {unported_a} unported (0x93DCDC), {refused} refused", v.cases.len());
        assert!(merged > 0 && left_alone > 0 && unported_a > 0, "every outcome is reached: {merged} merged, {left_alone} left alone, {unported_a} unported, {refused} refused: {why:?}");
    }
}

/// Job geom_c059: `0x93C0B0` whole (the planar arm `0x93C64A`–`0x93CA9B` among it) against [`planes`].
#[cfg(test)]
mod fn_vectors_geom_c059 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
    fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }
    fn lanes(b: &[u8], at: usize) -> [u32; 4] {
        std::array::from_fn(|k| word(b, at + 4 * k))
    }
    fn bits(p: &[f32; 4]) -> [u32; 4] {
        p.map(f32::to_bits)
    }

    /// `FUN_0093C0B0(&done, block, builder, geometry, &out, &planar, &planes, &faces)` on a hull of vertices 0 to 2 and a
    /// table of six or twelve half-edges (specs `0093c0b0_tri.yaml`, `0093c0b0_quad.yaml`): the rows' inputs are `done`,
    /// `block`, `builder` (vertices, edges, count), `geometry`, `out`, `planar`, `planes`, `faces`, the vertices, the edges,
    /// the planes' and the faces' storage; the captures are `done`, `out`, `planar`, the planes' and faces' arrays and their
    /// storage. Compared: the done byte, the planar flag, `out` (planar rows; untouched otherwise), the planes' size and
    /// every plane's four lanes, the faces' size and every record's plane and three edge pointers.
    fn check(text: &str, name: &str, edge_count: usize) {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x0093c0b0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let (mut planar_rows, mut flat_rows, mut side_planes) = (0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "{name} case {}", c.index);
            let nverts = if edge_count == 6 { 3 } else { 4 };
            let verts: Vec<[f32; 4]> = (0..nverts).map(|k| lanes(&c.inputs[8], 16 * k).map(f32::from_bits)).collect();
            let hull: Vec<Edge> = (0..edge_count)
                .map(|k| Edge { v: half(&c.inputs[9], 8 * k), twin: half(&c.inputs[9], 8 * k + 2), next: half(&c.inputs[9], 8 * k + 4), flags: 0 })
                .collect();
            let (got_planes, got_faces, got_out) = planes(&hull, &verts, BLOCK.t8).unwrap_or_else(|e| panic!("{name} case {}: {e}", c.index));
            assert_eq!(c.outputs[0][0], 1, "{name} case {}: done", c.index);
            let planar = c.outputs[2][0];
            assert_eq!(planar, u8::from(got_out.is_some()), "{name} case {}: the planar flag", c.index);
            match got_out {
                Some(o) => {
                    assert_eq!(lanes(&c.outputs[1], 0), bits(&o), "{name} case {}: out", c.index);
                    planar_rows += 1;
                }
                None => {
                    assert_eq!(c.outputs[1], c.inputs[4], "{name} case {}: out untouched", c.index);
                    flat_rows += 1;
                }
            }
            assert_eq!(word(&c.outputs[3], 4) as usize, got_planes.len(), "{name} case {}: the planes' size", c.index);
            for (k, p) in got_planes.iter().enumerate() {
                assert_eq!(lanes(&c.outputs[5], 16 * k), bits(p), "{name} case {}: plane {k}", c.index);
            }
            assert_eq!(word(&c.outputs[4], 4) as usize, got_faces.len(), "{name} case {}: the faces' size", c.index);
            let edges_at = word(&c.inputs[2], 4);
            for (k, f) in got_faces.iter().enumerate() {
                assert_eq!(lanes(&c.outputs[6], 32 * k), bits(&f.plane), "{name} case {}: face {k} plane", c.index);
                for (l, e) in f.e.iter().enumerate() {
                    assert_eq!(word(&c.outputs[6], 32 * k + 0x10 + 4 * l), edges_at + 8 * (*e as u32), "{name} case {}: face {k} edge {l}", c.index);
                }
            }
            side_planes += got_planes.len().saturating_sub(got_faces.len());
        }
        println!("{name}: {} rows, {planar_rows} planar, {flat_rows} not, {side_planes} planes beyond the faces'", v.cases.len());
        assert!(planar_rows > 100 && side_planes > 100, "{name}: the planar arm is reached ({planar_rows} planar rows, {side_planes} extra planes)");
    }

    #[test]
    fn fn_0093c0b0_planar_triangle() {
        check(include_str!("../../tests/fn_vectors/0093c0b0_tri.vec"), "tri", 6);
    }

    #[test]
    fn fn_0093c0b0_planar_quad() {
        check(include_str!("../../tests/fn_vectors/0093c0b0_quad.vec"), "quad", 12);
    }
}

/// Job hull_planar: the hull builder's planar path and the gap rows of createConvexGeometry.
#[cfg(test)]
mod fn_vectors_hull_planar {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x942EF0(&ok, &points, builder, geometry, &planes, &faces, tolerance)`, cdecl. Spec `tests/fn_vectors/00942ef0.yaml`:
    /// inputs `[1]` points, `[3]` geometry, `[4]` planes, `[5]` faces (each a {base, count} pair, the count at +4), `[6]`
    /// tolerance, `[7]`..`[9]` the point, vertex and plane records, `[10]` the face records, `[11]` the edges (the u16 vertex
    /// of edge k at 8k). Output `[0]` the ok byte; the port's [`planar_valid`] answers it. A face's `v` is the vertex of
    /// each of its three edge pointers in the record's order (the records are as `0x939410` left them).
    #[test]
    fn fn_00942ef0_planar_valid() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00942ef0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00942ef0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let records = |buf: &[u8], count: u32| -> Vec<[f32; 4]> {
            (0..count as usize).map(|k| core::array::from_fn(|j| f32::from_bits(word(buf, 16 * k + 4 * j)))).collect()
        };
        let (mut passes, mut fails, mut inside_fails) = (0usize, 0usize, 0usize);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            // every count is bounded by the records its buffer holds before anything is sized by it
            let bounded = |array: usize, buffer: usize, stride: usize| {
                let n = word(&c.inputs[array], 4);
                assert!(n as usize <= c.inputs[buffer].len() / stride, "case {}: count {n:#X} of input {array}", c.index);
                n
            };
            let points = records(&c.inputs[7], bounded(1, 7, 16));
            let verts = records(&c.inputs[8], bounded(3, 8, 16));
            let planes = records(&c.inputs[9], bounded(4, 9, 16));
            let tolerance = f32::from_bits(word(&c.inputs[6], 0));
            let vertex = |k: usize| u16::from_le_bytes([c.inputs[11][8 * k], c.inputs[11][8 * k + 1]]);
            let faces: Vec<Face> = (0..bounded(5, 10, 32) as usize)
                .map(|i| Face { plane: [0.0; 4], v: [vertex(3 * i), vertex(3 * i + 1), vertex(3 * i + 2)], e: [3 * i, 3 * i + 1, 3 * i + 2] })
                .collect();
            let got = planar_valid(&points, &verts, &planes, &faces, tolerance);
            assert_eq!(c.outputs[0][0], u8::from(got), "case {}: exe and port differ", c.index);
            if inside(&points, &verts, &planes, tolerance).is_err() {
                inside_fails += 1;
            }
            if got {
                passes += 1;
            } else {
                fails += 1;
            }
        }
        println!("0x942EF0 rows {}: {passes} ok, {fails} not ok, {inside_fails} with 0x942DD0 failing", v.cases.len());
        assert!(passes > 0 && fails > 0 && inside_fails > 0, "outcomes reached: {passes} ok, {fails} not, {inside_fails} inside failures");
    }

    /// `0x905C00(&{points, n, 0x10}, &builder, &geometry, 1)` on flat point sets (every z 0; spec
    /// `tests/fn_vectors/00905c00_flat.yaml`, the layout and the inputs of `fn_00905c00_adapter_direct_path`): the hull has
    /// two back-to-back faces, `0x93C0B0` sets the planar flag and `0x943290` answers through `0x942EF0` (`0x9433CC`).
    /// [`adapter_rows`] compares them: a set whose hull the validity test refuses is built again by the retries
    /// `0x93FADF`, up to three times.
    #[test]
    fn fn_00905c00_flat_planar_path() {
        use super::fn_vectors::{adapter_rows, Tally};
        let tally = adapter_rows(include_str!("../../tests/fn_vectors/00905c00_flat.vec"));
        println!("0x905C00 flat rows: {tally:?}");
        // all 59 sets: 17 pass at once, 41 take all three retries, and the all-zero set has no face (0x93CAE7)
        let unbuilt = std::collections::BTreeMap::from([("0x93C55C".to_string(), 1)]);
        assert_eq!(tally, Tally { compared: [17, 0, 0, 41], unbuilt }, "rows compared by retries, and rows not built by address");
    }

    /// `0x9399E0(&vertices)`, cdecl. Spec `tests/fn_vectors/009399e0.yaml`: inputs `[0]` the hkArray (count at +4),
    /// `[1]` the vertex records. Outputs `[0]` the array after the call, `[1]` the records: the kept vertices in order at
    /// the front and, behind them, whatever the copies left (the words past the new count are the input's).
    #[test]
    fn fn_009399e0_keep_zero_w() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/009399e0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x009399e0"), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let (mut dropped, mut kept_all, mut short) = (0usize, 0usize, 0usize);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let n = word(&c.inputs[0], 4) as usize;
            assert!(n <= c.inputs[1].len() / 16, "case {}: count {n:#X}", c.index);
            let mut verts: Vec<[f32; 4]> = (0..n).map(|k| core::array::from_fn(|j| f32::from_bits(word(&c.inputs[1], 16 * k + 4 * j)))).collect();
            keep_zero_w(&mut verts);
            assert_eq!(word(&c.outputs[0], 4) as usize, verts.len(), "case {}: the count", c.index);
            assert_eq!((word(&c.outputs[0], 0), word(&c.outputs[0], 8)), (word(&c.inputs[0], 0), word(&c.inputs[0], 8)), "case {}: base and capacity", c.index);
            // the records in full: the kept vertices, then the input's words from the new count on
            let mut want = c.inputs[1].clone();
            for (k, p) in verts.iter().enumerate() {
                for (j, lane) in p.iter().enumerate() {
                    want[16 * k + 4 * j..16 * k + 4 * j + 4].copy_from_slice(&lane.to_bits().to_le_bytes());
                }
            }
            assert_eq!(c.outputs[1], want, "case {}: the records", c.index);
            if verts.len() < n {
                dropped += 1;
            } else {
                kept_all += 1;
            }
            if n < 4 {
                short += 1;
            }
        }
        assert!(dropped > 0 && kept_all > 0 && short > 0, "dropped {dropped}, kept all {kept_all}, below four {short}");
    }

    /// createConvexGeometry on the eight-point clouds of `0x948870`'s spec (`00948870_cloud.vec`): every row has a hull
    /// (the rows whose hull keeps five to seven vertices went through `0x9399E0`'s one-at-a-time loop, `0x939AB1`). The
    /// exe's hull properties of each row are compared by `inertia`'s `fn_00948870_cloud_convex_vertices`.
    #[test]
    fn fn_00948870_cloud_every_row_has_a_hull() {
        let v = Vectors::parse(include_str!("../../tests/fn_vectors/00948870_cloud.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00948870"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        let (mut by_count, mut hulls) = ([0usize; 9], 0usize);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let mass = f32::from_bits(word(&c.inputs[3], 0));
            let points: Vec<[f32; 4]> = (0..8).map(|i| core::array::from_fn(|k| f32::from_bits(word(&c.inputs[0], 16 * i + 4 * k)))).collect();
            if !(mass > 0.0 || mass.is_nan()) {
                continue;
            }
            let g = convex_geometry(&points).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
            by_count[g.vertices.len()] += 1;
            hulls += 1;
        }
        println!("0x948870 cloud rows with a hull {hulls}, by vertex count {by_count:?}");
        assert!(by_count[5..8].iter().all(|&n| n > 0) && by_count[8] > 0, "hulls of five to eight vertices: {by_count:?}");
    }
}
/// The rows of the retry path's functions against the exe's bytes.
#[cfg(test)]
mod fn_vectors_hull_retry {
    use super::fn_vectors::adapter_rows;
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
        }
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    fn lanes(b: &[u8], at: usize) -> [f32; 4] {
        core::array::from_fn(|k| f32::from_bits(word(b, at + 4 * k)))
    }

    /// The count at +4 of an hkArray input, bounded by the records its buffer holds before anything is sized by it.
    fn vertices(c: &Case, array: usize, records: usize) -> Vec<[f32; 4]> {
        let n = word(&c.inputs[array], 4) as usize;
        assert!(n <= c.inputs[records].len() / 16, "case {}: count {n:#X}", c.index);
        (0..n).map(|k| lanes(&c.inputs[records], 16 * k)).collect()
    }

    /// Whether any input word of the row is a signalling NaN. The harness keeps one through `fld`, a processor
    /// quiets it: on such a row the NaN outputs are compared with their quiet bit set on both sides.
    fn signalling(c: &Case) -> bool {
        c.inputs.iter().any(|b| {
            (0..b.len() / 4).any(|k| {
                let w = word(b, 4 * k);
                w & 0x7F80_0000 == 0x7F80_0000 && w & 0x007F_FFFF != 0 && w & 0x0040_0000 == 0
            })
        })
    }

    /// Bit for bit, but for the two NaN cases: a signalling-NaN row (above), and an invalid operation, which gives
    /// `0xFFC00000` on the exe's processor and `0x7FC00000` on the arm64 machine the tests run on.
    fn same(exe: u32, port: f32, snan_row: bool) -> bool {
        let quiet = |w: u32| if snan_row && f32::from_bits(w).is_nan() { w | 0x0040_0000 } else { w };
        let (exe, port) = (quiet(exe), quiet(port.to_bits()));
        exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    fn check_lanes(c: &Case, output: usize, at: usize, port: [f32; 4], what: &str) {
        let snan = signalling(c);
        for (k, p) in port.iter().enumerate() {
            let e = word(&c.outputs[output], at + 4 * k);
            assert!(same(e, *p, snan), "case {}: {what} lane {k}: exe {e:#010x}, port {:#010x}", c.index, p.to_bits());
        }
    }

    /// `0x938810`: the box, and nothing for no vertex.
    #[test]
    fn fn_00938810_bounds() {
        let v = load(include_str!("../../tests/fn_vectors/00938810.vec"), "0x00938810");
        let mut empty = 0;
        for c in &v.cases {
            match bounds(&vertices(c, 0, 2)) {
                Some((min, max)) => {
                    check_lanes(c, 0, 0, min, "min");
                    check_lanes(c, 0, 0x10, max, "max");
                }
                None => {
                    empty += 1;
                    assert_eq!(c.outputs[0], [0xCD; 0x20], "case {}: nothing written", c.index);
                }
            }
        }
        assert!(empty > 0 && empty < v.cases.len(), "both outcomes: {empty} of {}", v.cases.len());
    }

    /// `0x9389C0` (with the jump's `sub esp` poked in, see the spec): extent, centre and every vertex.
    #[test]
    fn fn_009389c0_normalize() {
        let v = load(include_str!("../../tests/fn_vectors/009389c0.vec"), "0x009389c0");
        for c in &v.cases {
            let mut verts = vertices(c, 0, 3);
            let (extent, center) = normalize(&mut verts).expect("at least one vertex");
            check_lanes(c, 0, 0, extent, "extent");
            check_lanes(c, 1, 0, center, "centre");
            for (k, p) in verts.iter().enumerate() {
                check_lanes(c, 2, 16 * k, *p, "vertex");
            }
        }
    }

    /// `0x938BE0`: every vertex.
    #[test]
    fn fn_00938be0_restore() {
        let v = load(include_str!("../../tests/fn_vectors/00938be0.vec"), "0x00938be0");
        for c in &v.cases {
            let mut verts = vertices(c, 0, 3);
            restore(&mut verts, lanes(&c.inputs[1], 0), lanes(&c.inputs[2], 0));
            for (k, p) in verts.iter().enumerate() {
                check_lanes(c, 0, 16 * k, *p, "vertex");
            }
        }
    }

    /// `0x93B890`: the out byte, every vertex word and every edge word, on the builder's hulls and on a tetrahedron
    /// with a vertex no edge leaves, a face of zero area and a vertex that comes in marked (`0093b890_edges.yaml`).
    #[test]
    fn fn_0093b890_simplify() {
        let files = [
            load(include_str!("../../tests/fn_vectors/0093b890.vec"), "0x0093b890"),
            load(include_str!("../../tests/fn_vectors/0093b890_edges.vec"), "0x0093b890"),
        ];
        assert_eq!(files[1].cases.len(), 3, "the tetrahedron rows");
        let rows: usize = files.iter().map(|v| v.cases.len()).sum();
        let (mut marked, mut unmarked, mut off) = (0, 0, 0);
        for c in files.iter().flat_map(|v| &v.cases) {
            let count = word(&c.inputs[1], 8) as usize;
            assert!(count <= c.inputs[7].len() / 8, "case {}: edge count {count:#X}", c.index);
            let half = |k: usize| u16::from_le_bytes([c.inputs[7][2 * k], c.inputs[7][2 * k + 1]]);
            let mut edges: Vec<Edge> =
                (0..count).map(|e| Edge { v: half(4 * e), twin: half(4 * e + 1), next: half(4 * e + 2), flags: half(4 * e + 3) }).collect();
            let mut verts: Vec<[f32; 4]> = (0..c.inputs[6].len() / 16).map(|k| lanes(&c.inputs[6], 16 * k)).collect();
            let (lo, hi) = (word(&c.inputs[2], 0) as i32, word(&c.inputs[3], 0) as i32);
            assert!(lo >= 0 && hi < verts.len() as i32, "case {}: range {lo}..={hi}", c.index);
            assert_eq!(word(&c.inputs[4], 12), TOL_C, "case {}: the block's +0xC", c.index);
            let blk = Block { simplify: c.inputs[4][0] != 0, t8: f32::from_bits(word(&c.inputs[4], 8)), ..BLOCK };
            let out = simplify(&mut verts, &mut edges, lo, hi, blk).expect("finite vertices");
            assert_eq!(c.outputs[0][0], u8::from(out), "case {}: the out byte", c.index);
            for (k, p) in verts.iter().enumerate() {
                check_lanes(c, 1, 16 * k, *p, "vertex");
            }
            let mut want = c.inputs[7].clone();
            for (e, edge) in edges.iter().enumerate() {
                for (k, x) in [edge.v, edge.twin, edge.next, edge.flags].iter().enumerate() {
                    want[8 * e + 2 * k..8 * e + 2 * k + 2].copy_from_slice(&x.to_le_bytes());
                }
            }
            assert_eq!(c.outputs[2], want, "case {}: the edges", c.index);
            if !blk.simplify {
                off += 1;
            } else if out {
                marked += 1;
            } else {
                unmarked += 1;
            }
        }
        println!("0x93B890 rows {rows}: {marked} marked, {unmarked} not, {off} with byte 0 clear");
        assert!(marked > 0 && unmarked > 0 && off > 0, "outcomes: {marked} marked, {unmarked} not, {off} off");
    }

    /// `0x93F7C0` with its retries (the byte-1 arms of `0x93F630` and `0x943290`), on sets the validity test
    /// refuses at first ([`adapter_rows`]).
    #[test]
    fn fn_00905c00_retried_hulls() {
        let tally = adapter_rows(include_str!("../../tests/fn_vectors/00905c00_retry.vec"));
        println!("0x905C00 retry rows: {tally:?}");
        assert_eq!((tally.compared, tally.unbuilt.len()), ([0, 24, 0, 30], 0), "rows compared by retries, rows not built");
        // six rows whose third hull depends on the block's +8, three that pass at the second retry
        let tally = adapter_rows(include_str!("../../tests/fn_vectors/00905c00_blocks.vec"));
        println!("0x905C00 block rows: {tally:?}");
        assert_eq!((tally.compared, tally.unbuilt.len()), ([0, 0, 3, 6], 0), "rows compared by retries, rows not built");
    }
}
