//! The triangle search of a bullet's mark: which of the struck model's own triangles a hit keeps, and the picture
//! coordinate each carries. Ported from `FUN_00499810` (the candidate search), `FUN_0049AAE0` (the keep test, with
//! `FUN_0049A7A0`, `FUN_0049A670` and `FUN_0049A910`) and `FUN_0049718B` (`0x4975B8`..`0x497E47`, the coordinates), all read
//! from the decompile (`ghidra/pc-v10`); `HANDOVER_READS_1I.md` section 4 is the recipe.
//!
//! Frame: the model's own (object-local); the caller moves the hit point and normal into it and the kept corners out.
//! A kept triangle is copied whole, nothing is clipped.

use mercs2_core::glam::Vec3;

/// The box the search takes for a bullet (`DAT_00B9854C`), the half extent of the cut around the hit point.
pub const BULLET_BOX: f32 = 0.2;
/// The half extent the picture's coordinates span for a bullet (`DAT_00BEAFA4`); the exe's scale is `0.5 / this`.
pub const BULLET_UV_HALF: f32 = 0.16;
/// `0x100`, the cap on candidates `FUN_0049718B` passes to `FUN_00499810`.
pub const CANDIDATE_CAP: usize = 0x100;

/// One surface of a model: the triangles of a draw (one PRMT range) and the surface key of its material.
#[derive(Clone, Debug, Default)]
pub struct SurfacePart {
    /// The LOD block the geometry came from (0 = resident, higher = finer).
    pub rung: u8,
    /// The HIER node the part is mounted on (negative = none).
    pub node: i16,
    /// The material's last MTRL dword (`FUN_00499810` reads it at `[mat * 0x190 + 0x7C + M + 0x48]`).
    pub surface_key: u32,
    pub tris: Vec<[Vec3; 3]>,
}

/// One triangle the search kept.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    pub tri: [Vec3; 3],
    pub surface_key: u32,
    pub node: i16,
    /// The keep code of `FUN_0049AAE0` (0, 1, 3 = vertices inside the sphere, 4 = reached by the centre or an edge).
    pub code: u8,
    /// The picture coordinate of each corner.
    pub uv: [[f32; 2]; 3],
}

/// `FUN_0049A670`: the same-side test of `q` against the edge `p0 -> p1` with the triangle's third corner `p2`: the two
/// cross products point the same way.
fn same_side(p0: Vec3, p1: Vec3, p2: Vec3, q: Vec3) -> bool {
    let e = p1 - p0;
    (e.cross(q - p0)).dot(e.cross(p2 - p0)) >= 0.0
}

/// `FUN_0049A7A0`: the centre lies inside the triangle by the three same-side tests.
fn inside(tri: &[Vec3; 3], c: Vec3) -> bool {
    same_side(tri[0], tri[1], tri[2], c) && same_side(tri[1], tri[2], tri[0], c) && same_side(tri[2], tri[0], tri[1], c)
}

/// `FUN_0049A910`: the segment `p -> q` against the sphere (`c`, `r`): the quadratic's two roots overlap `0..=1`.
fn segment_hits_sphere(p: Vec3, q: Vec3, c: Vec3, r: f32) -> bool {
    let d = q - p;
    let len2 = d.length_squared();
    if len2 == 0.0 {
        return false;
    }
    let inv = 1.0 / len2;
    let t = (c - p).dot(d) * inv;
    let off = c - (p + d * t);
    let dist2 = off.length_squared();
    let r2 = r * r;
    if dist2 > r2 {
        return false;
    }
    if dist2 == r2 {
        return (0.0..=1.0).contains(&t);
    }
    let s = ((r2 - dist2) * inv).sqrt();
    let (t1, t2) = (t - s, t + s);
    (t1 >= 0.0 || t2 >= 0.0) && (t1 <= 1.0 || t2 <= 1.0)
}

/// `FUN_0049AAE0`: the keep code of `tri` against the sphere (`c`, `size`); 5 = dropped.
pub fn keep_code(tri: &[Vec3; 3], c: Vec3, size: f32) -> u8 {
    // On each axis some corner lies above c - size and some below c + size.
    for axis in 0..3 {
        let lo = tri.iter().any(|v| v[axis] > c[axis] - size);
        let hi = tri.iter().any(|v| v[axis] < c[axis] + size);
        if !(lo && hi) {
            return 5;
        }
    }
    let n = (tri[1] - tri[0]).cross(tri[2] - tri[0]);
    let len = n.length();
    let n = if len == 0.0 { Vec3::ZERO } else { n / len };
    if n.length_squared() < 0.5 {
        return 5;
    }
    let d = n.dot(c - tri[0]);
    if !(d <= size && -0.0 - size <= d) {
        return 5;
    }
    let r2 = size * size;
    let inside_count = tri.iter().filter(|v| (c - **v).length_squared() < r2).count();
    match inside_count {
        1 => 0,
        2 => 1,
        3 => 3,
        _ => {
            if inside(tri, c)
                || segment_hits_sphere(tri[0], tri[1], c, size)
                || segment_hits_sphere(tri[1], tri[2], c, size)
                || segment_hits_sphere(tri[2], tri[0], c, size)
            {
                4
            } else {
                5
            }
        }
    }
}

/// The frame the picture's coordinates are measured in, from the hit normal `n` (`0x4972E0`..`0x497380`): the first axis
/// is `n x Y` (`n x X` when that is shorter than `DAT_00B929D8` = 0.001), normalised.
pub fn uv_axis(n: Vec3) -> Vec3 {
    let a = n.cross(Vec3::Y);
    if a.length_squared() > 0.001 {
        return a.normalize();
    }
    n.cross(Vec3::X).normalize_or_zero()
}

/// The picture coordinate of `v` (`0x497C22`..`0x497DFD`): each axis is `(v - c) . axis * (0.5 / half) + 0.5`; the first
/// axis is `T` ([`uv_axis`]), the second the candidate's own normal crossed with `T`.
pub fn corner_uv(v: Vec3, c: Vec3, t: Vec3, b: Vec3, half: f32) -> [f32; 2] {
    let s = 0.5 / half;
    [(v - c).dot(t) * s + 0.5, (v - c).dot(b) * s + 0.5]
}

/// `FUN_00499810` over the `parts`: the triangles within `size` of `c` that [`keep_code`] keeps, up to `cap`, each with its
/// picture coordinates for the hit normal `n` and `uv_half`. Only the finest rung that yields a triangle answers
/// (INFERRED: which rung the exe's body table holds is not read).
pub fn search(parts: &[SurfacePart], c: Vec3, n: Vec3, size: f32, uv_half: f32, cap: usize) -> Vec<Candidate> {
    let mut rungs: Vec<u8> = parts.iter().map(|p| p.rung).collect();
    rungs.sort_unstable();
    rungs.dedup();
    let t = uv_axis(n);
    for rung in rungs.into_iter().rev() {
        let mut out = Vec::new();
        'parts: for p in parts.iter().filter(|p| p.rung == rung) {
            for tri in &p.tris {
                let code = keep_code(tri, c, size);
                if code == 5 {
                    continue;
                }
                let mut nt = (tri[1] - tri[0]).cross(tri[2] - tri[0]).normalize_or_zero();
                if nt == Vec3::ZERO {
                    nt = n;
                }
                let b = nt.cross(t).normalize_or_zero();
                let uv = tri.map(|v| corner_uv(v, c, t, b, uv_half));
                out.push(Candidate { tri: *tri, surface_key: p.surface_key, node: p.node, code, uv });
                if out.len() >= cap {
                    break 'parts;
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tri(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [Vec3; 3] {
        [Vec3::from(a), Vec3::from(b), Vec3::from(c)]
    }

    /// A big wall triangle with the hit in its middle has no corner in the sphere: the centre's projection keeps it (code 4).
    #[test]
    fn a_wall_triangle_the_centre_projects_into_is_kept_by_code_4() {
        let t = tri([-5.0, -5.0, 0.0], [5.0, -5.0, 0.0], [0.0, 5.0, 0.0]);
        assert_eq!(keep_code(&t, Vec3::new(0.0, 0.0, 0.05), 0.2), 4);
    }

    /// Control: the same triangle a metre off the plane is dropped, and one whose box misses is dropped.
    #[test]
    fn a_far_plane_or_a_missed_box_drops_the_triangle() {
        let t = tri([-5.0, -5.0, 0.0], [5.0, -5.0, 0.0], [0.0, 5.0, 0.0]);
        assert_eq!(keep_code(&t, Vec3::new(0.0, 0.0, 1.0), 0.2), 5);
        assert_eq!(keep_code(&t, Vec3::new(20.0, 0.0, 0.0), 0.2), 5);
    }

    /// Corners inside the sphere give codes 0, 1, 3.
    #[test]
    fn corners_inside_the_sphere_give_the_counted_codes() {
        let c = Vec3::ZERO;
        assert_eq!(keep_code(&tri([0.05, 0.0, 0.0], [3.0, 0.0, 0.0], [0.0, 3.0, 0.0]), c, 0.2), 0);
        assert_eq!(keep_code(&tri([0.05, 0.0, 0.0], [0.0, 0.05, 0.0], [3.0, 3.0, 0.0]), c, 0.2), 1);
        assert_eq!(keep_code(&tri([0.05, 0.0, 0.0], [0.0, 0.05, 0.0], [-0.05, 0.0, 0.0]), c, 0.2), 3);
    }

    /// A sliver whose edge only grazes the sphere is kept by the segment test; a degenerate normal is dropped.
    #[test]
    fn an_edge_through_the_sphere_keeps_and_a_degenerate_triangle_drops() {
        let t = tri([-3.0, 0.1, 0.0], [3.0, 0.1, 0.0], [3.0, 5.0, 0.0]);
        assert_eq!(keep_code(&t, Vec3::ZERO, 0.2), 4);
        let flat = tri([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
        assert_eq!(keep_code(&flat, Vec3::ZERO, 0.2), 5);
    }

    /// The picture coordinate of the hit point itself is the picture's middle, and one half-extent away is its edge.
    #[test]
    fn the_hit_point_is_the_pictures_middle() {
        let n = Vec3::Z;
        let t = uv_axis(n);
        let b = Vec3::Z.cross(t).normalize();
        assert_eq!(corner_uv(Vec3::ZERO, Vec3::ZERO, t, b, 0.16), [0.5, 0.5]);
        let edge = corner_uv(t * 0.16, Vec3::ZERO, t, b, 0.16);
        assert!((edge[0] - 1.0).abs() < 1e-6 && (edge[1] - 0.5).abs() < 1e-6);
    }

    /// The finest rung that has a kept triangle answers; a coarser one is not asked.
    #[test]
    fn the_finest_rung_with_a_kept_triangle_answers() {
        let wall = tri([-5.0, -5.0, 0.0], [5.0, -5.0, 0.0], [0.0, 5.0, 0.0]);
        let parts = [
            SurfacePart { rung: 0, node: 0, surface_key: 1, tris: vec![wall] },
            SurfacePart { rung: 2, node: 0, surface_key: 2, tris: vec![wall] },
            SurfacePart { rung: 3, node: 0, surface_key: 3, tris: vec![tri([90.0, 0.0, 0.0], [91.0, 0.0, 0.0], [90.0, 1.0, 0.0])] },
        ];
        let got = search(&parts, Vec3::new(0.0, 0.0, 0.01), Vec3::Z, BULLET_BOX, BULLET_UV_HALF, CANDIDATE_CAP);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].surface_key, 2);
    }
}
